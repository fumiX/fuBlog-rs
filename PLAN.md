# fuBlog → Rust rewrite plan

Rewrite of [fuBlog](../fuBlog) (Express + TypeORM + Vue 3) as a server-rendered
Rust application: **axum** + **askama** templates + **datastar** for interactivity,
on the **existing Postgres schema**.

## Decisions

| Topic | Decision |
|---|---|
| Location | Separate repo `fublog-rs/fublog`; the TS repo stays as reference until parity |
| Database | Keep the existing schema. Fresh DBs get `0001_baseline.sql`; an existing TypeORM-managed DB is detected (last TypeORM migration `SnakeCaseMigration1682586239582`) and the baseline is marked as applied without running |
| Data access | `sqlx` with runtime-checked queries (no `DATABASE_URL` needed at build time) |
| Templating | askama (compile-time checked Jinja-like templates in `templates/`) |
| Frontend | datastar 1.0.x (vendored, `static/js/datastar.js`), Bootstrap 5.3.3 SCSS compiled by `grass` in `build.rs` with the existing fumiX theme |
| Auth | Server-side OIDC code flow (`openidconnect`), session cookie (`tower-sessions` + Postgres store) instead of Bearer tokens in localStorage |
| Markdown | `comrak` + `syntect` (classed highlighting) + `ammonia` sanitizing; Kroki diagrams via deflate + HTTP; custom image attribute syntax ported |
| Config | Same env var names as the TS server (`DATABASE_*`, `EMAIL_SMTP_*`, `APP_*`, OAuth provider vars, `OPENAI_API_KEY` …) so deployments keep their config |

## Phases

### Phase 0 — Foundation ✅
- [x] Cargo workspace, vendored datastar + Bootstrap, SCSS pipeline
- [x] Config from env, tracing, sqlx pool, migrations incl. TypeORM adoption
- [x] Base layout (navbar, footer, theme toggle), static assets embedded via `rust-embed`
- [x] Error type → HTML error page / status codes
- [x] `docker-compose.yml` for dev Postgres + mailhog (copied from TS repo), DB connect retry on startup

### Phase 1 — Read side (mostly done)
- [x] Posts list with paging (`/posts?page=N`), drafts visible only to editors/authors
- [x] Full-text search via `search_posts` view (AND/OR operator) with datastar live search
- [x] Single post view (`/posts/post/{id}`)
- [x] `/api/file/{sha256-prefix}` content-addressed file serving (keeps old URLs working)
- [x] Tag cloud (top 15 tags), server-rendered HTML instead of the canvas `wordcloud` library
- [ ] OG share image `/api/posts/{id}/og-image` (tiny-skia + ab_glyph)

### Phase 2 — Authentication & users
- [ ] OIDC login for GOOGLE / GITLAB / FAKE providers (env-configured, same vars as `load-oauth-providers-from-env.ts`)
- [ ] Registration flow (username/full name/profile picture as data URL), first admin via `ADMIN_LOGIN`
- [ ] Session handling, logout, `LoggedInUser` extractor + permissions (ADMIN / WRITER / EDITOR)
- [ ] Admin users view with role editing (datastar)
- [ ] Port the dev fake OAuth portal as a second workspace crate `fublog-portal`

### Phase 3 — Editing
- [ ] New/edit post form, tags with fuzzy autocomplete (`pg_trgm` similarity)
- [ ] Live markdown preview via datastar SSE (debounced)
- [ ] Attachments (image/audio upload, sha256 dedup into `file`), insert at cursor
- [ ] Delete post (fix: migration adding `ON DELETE CASCADE` to `post_tag`/`attachment`)
- [ ] Full markdown pipeline: Kroki, image attributes, `audio:` images, iframes allowed

### Phase 4 — Extras
- [ ] OpenAI summary + DALL·E image generation (`async-openai`)
- [ ] SMTP notification on registration (`lettre`)
- [ ] GitHub sharepic proxy with hourly cache/ETag
- [x] i18n (de/en from the existing JSON files, via `Accept-Language`)
- [x] Light/dark toggle (datastar signal, persisted in localStorage)
- [ ] Split-flap display, language switcher, Font Awesome icons

### Phase 5 — Cutover
- [ ] Dockerfile (static binary, assets embedded), deployment docs
- [ ] Verify against a copy of the production DB (adoption path, FTS ranking, file URLs)
- [ ] Integration tests for routes (sqlx test DB)
- [ ] CI (GitHub Actions: fmt, clippy, test)

## URL compatibility

Public URLs of the Vue app are kept so existing links keep working:
`/posts`, `/posts/post/{id}`, `/posts/post/new`, `/posts/post/{id}/edit`, `/login`,
`/administration`, `/api/file/{sha256}`, `/api/posts/{id}/og-image`, `/api/utility/github-sharepic`.
