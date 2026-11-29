//! Integration tests: requests through the complete router (incl. middleware) against a real database.
//!
//! Each test gets a fresh, migrated database from `sqlx::test` (`DATABASE_URL` must point to a Postgres
//! server where the user may create databases, see `.cargo/config.toml`).

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Method, Request, StatusCode, header},
};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::{
    config::Config,
    db,
    markdown::MarkdownRenderer,
    model::UserRole,
    oauth::Providers,
    repo::{self, PostInput},
    routes,
    session::{self, SessionData},
    state::AppState,
};

const ORIGIN: &str = "http://localhost:5000";

struct TestApp {
    router: Router,
    pool: PgPool,
}

struct Response {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Response {
    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("no JSON ({e}): {}", self.body))
    }

    fn location(&self) -> &str {
        self.headers.get(header::LOCATION).and_then(|l| l.to_str().ok()).unwrap_or_default()
    }
}

/// A logged-in user: id and session token.
struct User {
    id: i64,
    token: String,
}

impl TestApp {
    fn new(pool: PgPool) -> Self {
        let config = Arc::new(Config::for_tests());
        let http = reqwest::Client::new();
        let state = AppState {
            db: pool.clone(),
            providers: Arc::new(Providers::new(Vec::new(), &config.oauth_redirect_uri).unwrap()),
            markdown: Arc::new(MarkdownRenderer::new(http.clone(), config.kroki_url.clone())),
            config,
            http,
            mailer: None,
            ai: None,
            sharepic: Arc::default(),
        };
        TestApp { router: routes::router(state), pool }
    }

    async fn user(&self, username: &str, roles: &[UserRole]) -> User {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO \"user\" (username, full_name, email, roles, is_active) VALUES ($1, $1, $1 || '@example.com', $2, TRUE) RETURNING id",
        )
        .bind(username)
        .bind(roles)
        .fetch_one(&self.pool)
        .await
        .unwrap();
        let token = session::create(&self.pool, Some(id), &SessionData::default(), 3600).await.unwrap();
        User { id, token }
    }

    async fn post(&self, author: &User, title: &str, markdown: &str, draft: bool, tags: &[&str]) -> i64 {
        let tags: Vec<String> = tags.iter().map(|t| t.to_string()).collect();
        let input = PostInput {
            title,
            description: "Beschreibung",
            markdown,
            sanitized_html: &format!("<p>{markdown}</p>"),
            draft,
            tags: &tags,
            attachments: &[],
        };
        repo::save_post(&self.pool, None, author.id, input).await.unwrap()
    }

    async fn request(
        &self,
        method: Method,
        uri: &str,
        user: Option<&User>,
        form: Option<&str>,
        extra: &[(&str, &str)],
    ) -> Response {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(user) = user {
            request = request.header(header::COOKIE, format!("{}={}", session::COOKIE_NAME, user.token));
        }
        if form.is_some() {
            request = request
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(header::ORIGIN, ORIGIN);
        }
        for (name, value) in extra {
            request = request.header(*name, *value);
        }
        let request = request.body(form.map(|f| Body::from(f.to_string())).unwrap_or_default()).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Response { status, headers, body: String::from_utf8_lossy(&bytes).into_owned() }
    }

    async fn get(&self, uri: &str, user: Option<&User>) -> Response {
        self.request(Method::GET, uri, user, None, &[]).await
    }

    async fn post_form(&self, uri: &str, user: Option<&User>, form: &str) -> Response {
        self.request(Method::POST, uri, user, Some(form), &[]).await
    }

    /// Request to the JSON API with an access token; `body` is sent as JSON, `raw` as is.
    async fn api(&self, method: Method, uri: &str, token: Option<&str>, body: Option<serde_json::Value>) -> Response {
        let body = body.map(|b| ("application/json", b.to_string().into_bytes()));
        self.api_raw(method, uri, token, body).await
    }

    async fn api_raw(&self, method: Method, uri: &str, token: Option<&str>, body: Option<(&str, Vec<u8>)>) -> Response {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(token) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let body = match body {
            Some((content_type, bytes)) => {
                request = request.header(header::CONTENT_TYPE, content_type);
                Body::from(bytes)
            }
            None => Body::empty(),
        };
        let response = self.router.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        Response { status, headers, body: String::from_utf8_lossy(&bytes).into_owned() }
    }

    async fn api_token(&self, user: &User) -> String {
        crate::api_token::create(&self.pool, user.id, "test").await.unwrap()
    }

    async fn count(&self, sql: &'static str, id: i64) -> i64 {
        sqlx::query_scalar(sql).bind(id).fetch_one(&self.pool).await.unwrap()
    }
}

fn post_links(body: &str) -> usize {
    body.matches("class=\"text-reset text-decoration-none\" href=\"/posts/post/").count()
}

// ---------------------------------------------------------------------------------------------------------------------
// Reading

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn health_and_static_files(pool: PgPool) {
    let app = TestApp::new(pool);
    let r = app.get("/health", None).await;
    assert_eq!((r.status, r.body.as_str()), (StatusCode::OK, "ok"));
    let r = app.get("/static/style.css", None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains(".hljs"));
    let r = app.get("/", None).await;
    assert_eq!((r.status, r.location()), (StatusCode::PERMANENT_REDIRECT, "/posts"));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn posts_paging_and_draft_visibility(pool: PgPool) {
    let app = TestApp::new(pool);
    let writer = app.user("writer", &[UserRole::Writer]).await;
    let other = app.user("other", &[UserRole::Writer]).await;
    let editor = app.user("editor", &[UserRole::Editor]).await;
    for i in 1..=12 {
        app.post(&writer, &format!("Post {i}"), "Text", false, &[]).await;
    }
    let draft = app.post(&writer, "Geheimer Entwurf", "Text", true, &[]).await;

    let page1 = app.get("/posts", None).await;
    assert_eq!(page1.status, StatusCode::OK);
    assert_eq!(post_links(&page1.body), 10);
    assert!(!page1.body.contains("Geheimer Entwurf"));
    let page2 = app.get("/posts?page=2", None).await;
    assert_eq!(post_links(&page2.body), 2);

    // drafts: visible for the author and editors, not for others
    assert!(app.get("/posts", Some(&writer)).await.body.contains("Geheimer Entwurf"));
    assert!(app.get("/posts", Some(&editor)).await.body.contains("Geheimer Entwurf"));
    assert!(!app.get("/posts", Some(&other)).await.body.contains("Geheimer Entwurf"));
    let url = format!("/posts/post/{draft}");
    assert_eq!(app.get(&url, None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get(&url, Some(&other)).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get(&url, Some(&writer)).await.status, StatusCode::OK);
    assert_eq!(app.get("/posts/post/abc", None).await.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn search_and_live_search(pool: PgPool) {
    let app = TestApp::new(pool);
    let writer = app.user("writer", &[UserRole::Writer]).await;
    app.post(&writer, "Webserver mit Axum", "Rust ist schnell", false, &["rust"]).await;
    app.post(&writer, "Datenbanken", "Postgres ist eine Datenbank", false, &["sql"]).await;
    app.post(&writer, "Geheim", "Rust Entwurf", true, &[]).await;

    let r = app.get("/posts?search=rust", None).await;
    assert_eq!(post_links(&r.body), 1, "drafts are not found");
    assert!(r.body.contains("Webserver mit Axum"));
    let r = app.get("/posts?search=axum%20postgres&operator=or", None).await;
    assert_eq!(post_links(&r.body), 2);
    let r = app.get("/posts?search=axum%20postgres", None).await;
    assert_eq!(post_links(&r.body), 0);
    // tsquery syntax characters must not cause errors
    assert_eq!(app.get("/posts?search=%26%7C!%3A*(", None).await.status, StatusCode::OK);

    // datastar live search: SSE with the list fragment and the new browser URL
    let signals = "%7B%22search%22%3A%22rust%22%7D";
    let r = app
        .request(Method::GET, &format!("/posts/list?datastar={signals}"), None, None, &[("datastar-request", "true")])
        .await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("event: datastar-patch-elements") && r.body.contains("Webserver mit Axum"));
    assert!(r.body.contains("replaceState(null, '', \"/posts?page=1&search=rust\")"));
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn files_by_hash_prefix(pool: PgPool) {
    let app = TestApp::new(pool);
    let png = b"\x89PNG\r\n\x1a\nnot really a png";
    let sha = repo::store_file(&app.pool, png, "image/png").await.unwrap();
    assert_eq!(sha.len(), 43);

    let r = app.get(&format!("/api/file/{sha}"), None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_TYPE], "image/png");
    let r = app.get(&format!("/api/file/{}", &sha[..12]), None).await;
    assert_eq!((r.status, r.location().to_string()), (StatusCode::SEE_OTHER, format!("/api/file/{sha}")));
    assert_eq!(app.get("/api/file/AAAAAAAAAAAAAAAA", None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get("/api/file/short", None).await.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn share_image(pool: PgPool) {
    let app = TestApp::new(pool);
    let writer = app.user("writer", &[UserRole::Writer]).await;
    let public = app.post(&writer, "Ein öffentlicher Post", "Text", false, &[]).await;
    let draft = app.post(&writer, "Entwurf", "Text", true, &[]).await;

    let r = app.get(&format!("/api/posts/{public}/og-image"), None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers[header::CONTENT_TYPE], "image/png");
    assert_eq!(app.get(&format!("/api/posts/{draft}/og-image"), None).await.status, StatusCode::NOT_FOUND);
    assert_eq!(app.get(&format!("/api/posts/{draft}/og-image"), Some(&writer)).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn languages(pool: PgPool) {
    let app = TestApp::new(pool);
    assert!(app.get("/posts", None).await.body.contains("Alle Posts"));
    let english = app.request(Method::GET, "/posts", None, None, &[("accept-language", "en-US,en;q=0.9")]).await;
    assert!(english.body.contains("All Posts"));
    let switch = app
        .request(
            Method::GET,
            "/language?lang=en",
            None,
            None,
            &[("host", "localhost:5000"), ("referer", "http://localhost:5000/posts?page=2")],
        )
        .await;
    assert_eq!((switch.status, switch.location()), (StatusCode::SEE_OTHER, "/posts?page=2"));
    assert!(switch.headers[header::SET_COOKIE].to_str().unwrap().starts_with("lang=en"));
    let with_cookie = app.request(Method::GET, "/posts", None, None, &[("cookie", "lang=en")]).await;
    assert!(with_cookie.body.contains("All Posts"));
    let not_found = app.get("/does/not/exist", None).await;
    assert_eq!(not_found.status, StatusCode::NOT_FOUND);
    assert!(not_found.body.contains("<split-flap-display"));
}

// ---------------------------------------------------------------------------------------------------------------------
// Writing

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn editor_permissions(pool: PgPool) {
    let app = TestApp::new(pool);
    let nobody = app.user("nobody", &[]).await;
    let writer = app.user("writer", &[UserRole::Writer]).await;
    assert_eq!(app.get("/posts/post/new", None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(app.get("/posts/post/new", Some(&nobody)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get("/posts/post/new", Some(&writer)).await.status, StatusCode::OK);
    let r = app.post_form("/posts/post/new", Some(&nobody), "title=x&markdown=y").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    let r = app.post_form("/posts/editor/preview", Some(&nobody), "markdown=y").await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn create_edit_and_delete_post(pool: PgPool) {
    let app = TestApp::new(pool);
    let writer = app.user("writer", &[UserRole::Writer]).await;
    let other = app.user("other", &[UserRole::Writer]).await;
    let editor = app.user("editor", &[UserRole::Editor]).await;
    let sha = repo::store_file(&app.pool, b"\x89PNG\r\n\x1a\nimage", "image/png").await.unwrap();

    // validation errors re-render the form
    let r = app.post_form("/posts/post/new", Some(&writer), "title=&markdown=").await;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.body.contains("alert-danger"));

    let form = format!(
        "title=Neuer+Post&description=Kurz&markdown=Hallo%0D%0A%0D%0A%3Cscript%3Ealert(1)%3C%2Fscript%3E%0D%0A%0D%0A%21%5BBild%5D({sha})\
         &tags=Rust&tags=rust&new_tag=Web&attachment={sha}+bild.png&draft=on"
    );
    let r = app.post_form("/posts/post/new", Some(&writer), &form).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let id: i64 = r.location().trim_start_matches("/posts/post/").parse().unwrap();

    let (markdown, html, draft): (String, String, bool) =
        sqlx::query_as("SELECT markdown, sanitized_html, draft FROM post WHERE id = $1")
            .bind(id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert!(draft);
    assert!(!markdown.contains('\r'), "line breaks are stored as LF");
    assert!(!html.contains("<script"), "{html}");
    assert!(html.contains(&format!("src=\"/api/file/{sha}\"")), "{html}");
    assert_eq!(
        app.count("SELECT count(*) FROM post_tag WHERE post_id = $1", id).await,
        2,
        "Rust (deduplicated) and Web"
    );
    assert_eq!(app.count("SELECT count(*) FROM attachment WHERE post_id = $1", id).await, 1);

    // the edit form is prefilled
    let r = app.get(&format!("/posts/post/{id}/edit"), Some(&writer)).await;
    assert!(r.body.contains("value=\"Neuer Post\"") && r.body.contains(&format!("value=\"{sha} bild.png\"")));

    // only the author and editors may edit
    let edit = format!("/posts/post/{id}/edit");
    assert_eq!(
        app.post_form(&edit, Some(&other), "title=X&markdown=Y").await.status,
        StatusCode::NOT_FOUND,
        "draft of someone else"
    );
    let r = app.post_form(&edit, Some(&editor), "title=Bearbeitet&markdown=Neu&tags=Rust").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    let (title, updated_by): (String, Option<i64>) =
        sqlx::query_as("SELECT title, updated_by_id FROM post WHERE id = $1")
            .bind(id)
            .fetch_one(&app.pool)
            .await
            .unwrap();
    assert_eq!((title.as_str(), updated_by), ("Bearbeitet", Some(editor.id)));
    assert_eq!(
        app.count("SELECT count(*) FROM attachment WHERE post_id = $1", id).await,
        0,
        "attachments not in the form are removed"
    );

    // deleting: not by other writers, by the author; tags and attachments go with the post
    let delete = format!("/posts/post/{id}/delete");
    assert_eq!(app.post_form(&delete, Some(&other), "").await.status, StatusCode::FORBIDDEN);
    let r = app.post_form(&delete, Some(&writer), "").await;
    assert_eq!((r.status, r.location()), (StatusCode::SEE_OTHER, "/posts"));
    assert_eq!(app.count("SELECT count(*) FROM post WHERE id = $1", id).await, 0);
    assert_eq!(app.count("SELECT count(*) FROM post_tag WHERE post_id = $1", id).await, 0);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn editor_fragments(pool: PgPool) {
    let app = TestApp::new(pool);
    let writer = app.user("writer", &[UserRole::Writer]).await;
    app.post(&writer, "Post", "Text", false, &["Datenbank", "Docker"]).await;
    let ds = [("datastar-request", "true"), ("content-type", "application/x-www-form-urlencoded"), ("origin", ORIGIN)];

    let r = app
        .request(Method::POST, "/posts/editor/preview", Some(&writer), Some("title=T&markdown=%23+Hallo"), &ds)
        .await;
    assert!(r.body.contains("<h1>Hallo</h1>"), "{}", r.body);
    let r = app
        .request(Method::POST, "/posts/editor/tag-suggestions", Some(&writer), Some("tags=Docker&new_tag=dat"), &ds)
        .await;
    assert!(r.body.contains(">Datenbank</button>") && !r.body.contains(">Docker</button>"), "{}", r.body);
    let r = app
        .request(Method::POST, "/posts/editor/tags?remove=Rust", Some(&writer), Some("tags=Rust&tags=Web"), &ds)
        .await;
    assert!(r.body.contains("value=\"Web\"") && !r.body.contains("value=\"Rust\""), "{}", r.body);
}

// ---------------------------------------------------------------------------------------------------------------------
// Users and security

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn cross_origin_requests_are_rejected(pool: PgPool) {
    let app = TestApp::new(pool);
    let writer = app.user("writer", &[UserRole::Writer]).await;
    let id = app.post(&writer, "Post", "Text", false, &[]).await;
    let r = app
        .request(
            Method::POST,
            &format!("/posts/post/{id}/delete"),
            Some(&writer),
            None,
            &[("origin", "https://evil.example")],
        )
        .await;
    assert_eq!(r.status, StatusCode::FORBIDDEN);
    assert_eq!(app.count("SELECT count(*) FROM post WHERE id = $1", id).await, 1);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn user_administration(pool: PgPool) {
    let app = TestApp::new(pool);
    let admin = app.user("admin", &[UserRole::Admin]).await;
    let writer = app.user("writer", &[UserRole::Writer]).await;

    assert_eq!(app.get("/administration", None).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(app.get("/administration", Some(&writer)).await.status, StatusCode::FORBIDDEN);
    assert!(app.get("/administration", Some(&admin)).await.body.contains("@writer"));

    let roles = format!("/administration/users/{}/roles", writer.id);
    assert_eq!(app.post_form(&roles, Some(&writer), "roles=ADMIN").await.status, StatusCode::FORBIDDEN);
    let r = app.post_form(&roles, Some(&admin), "roles=WRITER&roles=EDITOR").await;
    assert_eq!((r.status, r.location()), (StatusCode::SEE_OTHER, "/administration"));
    let stored: Vec<UserRole> = sqlx::query_scalar("SELECT roles FROM \"user\" WHERE id = $1")
        .bind(writer.id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(stored, vec![UserRole::Editor, UserRole::Writer]);

    // admins keep their own ADMIN role and cannot deactivate themselves
    let ds = [("datastar-request", "true"), ("content-type", "application/x-www-form-urlencoded"), ("origin", ORIGIN)];
    let r = app
        .request(
            Method::POST,
            &format!("/administration/users/{}/roles", admin.id),
            Some(&admin),
            Some("roles=WRITER"),
            &ds,
        )
        .await;
    assert!(r.body.contains("ADMIN-Rolle nicht selbst entziehen"), "{}", r.body);
    let r = app
        .request(Method::POST, &format!("/administration/users/{}/active", admin.id), Some(&admin), Some(""), &ds)
        .await;
    assert!(r.body.contains("nicht selbst deaktivieren"), "{}", r.body);

    // deactivating ends the sessions of the user
    assert!(app.get("/posts", Some(&writer)).await.body.contains("/logout"));
    let r = app.post_form(&format!("/administration/users/{}/active", writer.id), Some(&admin), "").await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
    assert!(!app.get("/posts", Some(&writer)).await.body.contains("/logout"));
    assert_eq!(app.count("SELECT count(*) FROM session WHERE user_id = $1", writer.id).await, 0);
}

// ---------------------------------------------------------------------------------------------------------------------
// Migrations

const TYPEORM_MIGRATIONS: &str =
    "CREATE TABLE migrations (id SERIAL PRIMARY KEY, timestamp BIGINT NOT NULL, name VARCHAR NOT NULL)";

async fn applied_versions(pool: &PgPool) -> Vec<i64> {
    sqlx::query_scalar("SELECT version FROM _sqlx_migrations ORDER BY version").fetch_all(pool).await.unwrap()
}

#[sqlx::test(migrations = false)]
async fn adopts_database_of_typescript_version(pool: PgPool) {
    // schema as created by TypeORM, plus its migrations table
    sqlx::raw_sql(include_str!("../migrations/0001_baseline.sql")).execute(&pool).await.unwrap();
    sqlx::raw_sql(TYPEORM_MIGRATIONS).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO migrations (timestamp, name) VALUES (1682586239582, 'SnakeCaseMigration1682586239582')")
        .execute(&pool)
        .await
        .unwrap();

    db::migrate(&pool).await.unwrap();
    assert_eq!(applied_versions(&pool).await, vec![1, 2, 3, 4]);
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.session') IS NOT NULL").fetch_one(&pool).await.unwrap();
    assert!(exists);
    // running again changes nothing
    db::migrate(&pool).await.unwrap();
}

#[sqlx::test(migrations = false)]
async fn refuses_outdated_typescript_database(pool: PgPool) {
    sqlx::raw_sql(TYPEORM_MIGRATIONS).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO migrations (timestamp, name) VALUES (1681904826817, 'ImagesWithSha256Sum1681904826817')")
        .execute(&pool)
        .await
        .unwrap();
    let error = db::migrate(&pool).await.unwrap_err();
    assert!(error.to_string().contains("SnakeCaseMigration1682586239582"), "{error}");
}

#[sqlx::test(migrations = false)]
async fn migrates_empty_database(pool: PgPool) {
    db::migrate(&pool).await.unwrap();
    assert_eq!(applied_versions(&pool).await, vec![1, 2, 3, 4]);
}

// ---------------------------------------------------------------------------------------------------------------------
// JSON API and access tokens

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage data";

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn access_tokens(pool: PgPool) {
    let app = TestApp::new(pool);
    let writer = app.user("writer", &[UserRole::Writer]).await;
    let reader = app.user("reader", &[]).await;

    // only authors get the token page
    assert_eq!(app.get("/profile/tokens", Some(&reader)).await.status, StatusCode::FORBIDDEN);
    assert_eq!(app.get("/profile/tokens", Some(&writer)).await.status, StatusCode::OK);
    let r = app.post_form("/profile/tokens", Some(&writer), "name=").await;
    assert!(r.body.contains("alert-danger"));

    // the new token is shown once, then only its name
    let r = app.post_form("/profile/tokens", Some(&writer), "name=Laptop").await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
    let start = r.body.find("value=\"fublog_").expect("token shown") + "value=\"".len();
    let token = &r.body[start..start + crate::api_token::PREFIX.len() + 43];
    let r = app.get("/profile/tokens", Some(&writer)).await;
    assert!(r.body.contains("Laptop") && !r.body.contains(token));

    // the token authenticates API requests, and records its use
    let r = app.api(Method::GET, "/api/v1/me", Some(token), None).await;
    assert_eq!(r.status, StatusCode::OK);
    assert_eq!(r.json()["username"], "writer");
    assert_eq!(r.json()["permissions"]["can_create_post"], true);
    assert_eq!(
        app.count("SELECT count(*) FROM api_token WHERE user_id = $1 AND last_used_at IS NOT NULL", writer.id).await,
        1
    );

    // …but not the HTML pages
    let r = app.api(Method::GET, "/profile/tokens", Some(token), None).await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);

    // wrong tokens and missing tokens give JSON errors
    for wrong in [None, Some("fublog_wrong"), Some("wrong")] {
        let r = app.api(Method::GET, "/api/v1/me", wrong, None).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        assert!(r.json()["error"].is_string());
    }
    assert_eq!(app.api(Method::GET, "/api/v1/nothing", Some(token), None).await.json()["error"], "Not found");

    // deactivated users can't use their tokens
    repo::set_user_active(&app.pool, writer.id, false).await.unwrap();
    assert_eq!(app.api(Method::GET, "/api/v1/me", Some(token), None).await.status, StatusCode::UNAUTHORIZED);
    repo::set_user_active(&app.pool, writer.id, true).await.unwrap();
    let writer = User {
        id: writer.id,
        token: session::create(&app.pool, Some(writer.id), &SessionData::default(), 3600).await.unwrap(),
    };

    // revoking: only own tokens
    let id: i64 = sqlx::query_scalar("SELECT id FROM api_token WHERE user_id = $1")
        .bind(writer.id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    app.post_form(&format!("/profile/tokens/{id}/delete"), Some(&reader), "").await;
    assert_eq!(app.api(Method::GET, "/api/v1/me", Some(token), None).await.status, StatusCode::OK);
    let r = app.post_form(&format!("/profile/tokens/{id}/delete"), Some(&writer), "").await;
    assert_eq!((r.status, r.location()), (StatusCode::SEE_OTHER, "/profile/tokens"));
    assert_eq!(app.api(Method::GET, "/api/v1/me", Some(token), None).await.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn api_files_tags_and_render(pool: PgPool) {
    let app = TestApp::new(pool);
    let writer = app.user("writer", &[UserRole::Writer]).await;
    let reader = app.user("reader", &[]).await;
    let token = app.api_token(&writer).await;
    let reader_token = app.api_token(&reader).await;

    // upload: type from the content, idempotent
    let upload = |token: String, data: &'static [u8]| {
        let app = &app;
        async move {
            app.api_raw(Method::POST, "/api/v1/files", Some(&token), Some(("application/octet-stream", data.to_vec())))
                .await
        }
    };
    let r = upload(token.clone(), PNG).await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(r.json()["mime_type"], "image/png");
    let sha = r.json()["sha256"].as_str().unwrap().to_string();
    assert_eq!(upload(token.clone(), PNG).await.json()["sha256"], sha.as_str());
    assert_eq!(upload(token.clone(), b"<svg></svg>").await.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(upload(reader_token.clone(), PNG).await.status, StatusCode::FORBIDDEN);

    let r = app.api(Method::GET, &format!("/api/v1/files/{sha}"), Some(&token), None).await;
    assert_eq!((r.status, r.json()["size"].as_i64()), (StatusCode::OK, Some(PNG.len() as i64)));
    let missing = "A".repeat(43);
    assert_eq!(
        app.api(Method::GET, &format!("/api/v1/files/{missing}"), Some(&token), None).await.status,
        StatusCode::NOT_FOUND
    );

    // render: unknown files and failing diagrams are reported (Kroki is not reachable in tests)
    let markdown = format!("![a]({sha})\n\n![b]({missing})\n\n```diagram-mermaid\ngraph TD; A-->B\n```\n");
    let r = app
        .api(
            Method::POST,
            "/api/v1/render",
            Some(&token),
            Some(serde_json::json!({"markdown": markdown, "html": true})),
        )
        .await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    let json = r.json();
    assert_eq!(json["unknown_files"], serde_json::json!([missing]));
    assert_eq!(json["diagram_errors"][0]["kind"], "mermaid");
    assert!(json["html"].as_str().unwrap().contains(&format!("/api/file/{sha}")));
    let r = app.api(Method::POST, "/api/v1/render", Some(&token), Some(serde_json::json!({"markdown": "ok"}))).await;
    assert_eq!(r.body, "{}");

    // tags with counts, search
    app.post(&writer, "A", "a", false, &["Rust", "Web"]).await;
    app.post(&writer, "B", "b", false, &["Rust"]).await;
    let r = app.api(Method::GET, "/api/v1/tags", Some(&token), None).await;
    assert_eq!(r.json(), serde_json::json!([{"name": "Rust", "count": 2}, {"name": "Web", "count": 1}]));
    let r = app.api(Method::GET, "/api/v1/tags?q=we", Some(&token), None).await;
    assert_eq!(r.json()[0]["name"], "Web");

    // malformed JSON gives a JSON error; images need an AI provider
    let r = app.api_raw(Method::POST, "/api/v1/render", Some(&token), Some(("application/json", b"{".to_vec()))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.json()["error"].is_string());
    let r = app.api(Method::POST, "/api/v1/images", Some(&token), Some(serde_json::json!({"prompt": "x"}))).await;
    assert_eq!(r.status, StatusCode::NOT_IMPLEMENTED);
}

#[sqlx::test(migrator = "crate::db::MIGRATOR")]
async fn api_posts(pool: PgPool) {
    let app = TestApp::new(pool);
    let writer = app.user("writer", &[UserRole::Writer]).await;
    let other = app.user("other", &[UserRole::Writer]).await;
    let reader = app.user("reader", &[]).await;
    let (token, other_token, reader_token) =
        (app.api_token(&writer).await, app.api_token(&other).await, app.api_token(&reader).await);
    let sha = repo::store_file(&app.pool, PNG, "image/png").await.unwrap();

    let post = serde_json::json!({
        "title": "  Per API  ",
        "description": "Kurz",
        "markdown": format!("Hallo\r\n\r\n![Bild]({sha})"),
        "tags": ["Rust", "rust", " Web "],
        "attachments": [{"sha256": sha, "filename": "bild.png"}, {"sha256": sha, "filename": "doppelt.png"}],
    });

    // permissions and validation
    assert_eq!(app.api(Method::POST, "/api/v1/posts", None, Some(post.clone())).await.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        app.api(Method::POST, "/api/v1/posts", Some(&reader_token), Some(post.clone())).await.status,
        StatusCode::FORBIDDEN
    );
    let r = app
        .api(Method::POST, "/api/v1/posts", Some(&token), Some(serde_json::json!({"title": " ", "markdown": ""})))
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(r.json()["details"].as_array().unwrap().len(), 2);
    let r = app
        .api(
            Method::POST,
            "/api/v1/posts",
            Some(&token),
            Some(serde_json::json!({"title": "x", "markdown": "y", "unknown": 1})),
        )
        .await;
    assert_eq!(r.status, StatusCode::UNPROCESSABLE_ENTITY, "unknown fields are rejected: {}", r.body);

    // create: a draft by default, normalized like in the editor
    let r = app.api(Method::POST, "/api/v1/posts", Some(&token), Some(post.clone())).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    let json = r.json();
    let id = json["id"].as_i64().unwrap();
    assert_eq!(json["title"], "Per API");
    assert_eq!(json["draft"], true);
    assert_eq!(json["tags"], serde_json::json!(["Rust", "Web"]));
    assert_eq!(json["markdown"], format!("Hallo\n\n![Bild]({sha})"));
    assert_eq!(json["attachments"].as_array().unwrap().len(), 1);
    assert_eq!(json["url"], format!("http://localhost:5000/posts/post/{id}"));
    assert!(json.get("warnings").is_none(), "{json}");
    let html: String = sqlx::query_scalar("SELECT sanitized_html FROM post WHERE id = $1")
        .bind(id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert!(html.contains(&format!("/api/file/{sha}")));

    // drafts are only visible to their author (and editors)
    assert_eq!(
        app.api(Method::GET, &format!("/api/v1/posts/{id}"), Some(&other_token), None).await.status,
        StatusCode::NOT_FOUND
    );
    let r = app.api(Method::GET, "/api/v1/posts", Some(&token), None).await;
    assert_eq!((r.json()["total"].as_i64(), r.json()["posts"][0]["id"].as_i64()), (Some(1), Some(id)));
    assert_eq!(app.api(Method::GET, "/api/v1/posts", Some(&other_token), None).await.json()["total"], 0);

    // update replaces everything; warnings for unknown files
    let created_at: time::PrimitiveDateTime = sqlx::query_scalar(
        "UPDATE post SET created_at = created_at - interval '3 days' WHERE id = $1 RETURNING created_at",
    )
    .bind(id)
    .fetch_one(&app.pool)
    .await
    .unwrap();
    let missing = "B".repeat(43);
    let update = serde_json::json!({"title": "Neu", "markdown": format!("![x]({missing})"), "draft": true});
    let r = app.api(Method::PUT, &format!("/api/v1/posts/{id}"), Some(&token), Some(update)).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert_eq!(r.json()["warnings"]["unknown_files"], serde_json::json!([missing]));
    assert_eq!((r.json()["tags"].as_array().unwrap().len(), r.json()["attachments"].as_array().unwrap().len()), (0, 0));

    // publishing a draft makes it the post's date; later updates keep the date
    let publish = serde_json::json!({"title": "Neu", "markdown": "Text", "draft": false});
    let r = app.api(Method::PUT, &format!("/api/v1/posts/{id}"), Some(&token), Some(publish.clone())).await;
    assert_eq!(r.json()["draft"], false);
    let published_at: time::PrimitiveDateTime =
        sqlx::query_scalar("SELECT created_at FROM post WHERE id = $1").bind(id).fetch_one(&app.pool).await.unwrap();
    assert!(published_at - created_at > time::Duration::days(2), "{created_at} → {published_at}");
    app.api(Method::PUT, &format!("/api/v1/posts/{id}"), Some(&token), Some(publish.clone())).await;
    let unchanged: time::PrimitiveDateTime =
        sqlx::query_scalar("SELECT created_at FROM post WHERE id = $1").bind(id).fetch_one(&app.pool).await.unwrap();
    assert_eq!(unchanged, published_at);

    // other writers may read, but not change the published post
    assert_eq!(
        app.api(Method::GET, &format!("/api/v1/posts/{id}"), Some(&other_token), None).await.json()["can_edit"],
        false
    );
    assert_eq!(
        app.api(Method::PUT, &format!("/api/v1/posts/{id}"), Some(&other_token), Some(publish)).await.status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(app.api(Method::GET, "/api/v1/posts/999", Some(&token), None).await.status, StatusCode::NOT_FOUND);
}
