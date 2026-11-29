# fuBlog → Rust rewrite plan

Rewrite of [fuBlog](../fuBlog) (Express + TypeORM + Vue 3) as a server-rendered
Rust application: **axum** + **askama** templates + **datastar** for interactivity,
on the **existing Postgres schema**.

## Decisions

| Topic | Decision |
|---|---|
| Location | Separate repo [fuBlog-rs](https://github.com/fumiX/fuBlog-rs); the TS repo is obsolete since the switchover (2026-11-28) |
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

### Phase 1 — Read side ✅
- [x] Posts list with paging (`/posts?page=N`), drafts visible only to editors/authors
- [x] Full-text search via `search_posts` view (AND/OR operator) with datastar live search
- [x] Single post view (`/posts/post/{id}`)
- [x] `/api/file/{sha256-prefix}` content-addressed file serving (keeps old URLs working)
- [x] Tag cloud (top 15 tags), server-rendered HTML instead of the canvas `wordcloud` library
- [x] OG share image `/api/posts/{id}/og-image` (tiny-skia + ab_glyph, 1280×640 like `opengraph.ts`); new: shows the post's key visual (first attached image) instead of the empty placeholder; drafts only for users who may see them

### Phase 2 — Authentication & users ✅
- [x] OIDC login (code flow + PKCE + nonce) for GOOGLE / GITLAB / FAKE providers, same env vars as `load-oauth-providers-from-env.ts`; callback stays at `/login` so registered redirect URIs keep working
- [x] Registration flow (username with live datastar check, full name, profile picture as data URL), first admin via `OAUTH_ADMIN_*`
- [x] Server-side sessions (`session` table, token hash only, rotated on login), logout, `CurrentUser`/`RequireUser` extractors, permissions (ADMIN / WRITER / EDITOR)
- [x] Admin users view, roles edited via datastar checkboxes (works without JS too); admins cannot remove their own ADMIN role
- [x] Same-origin check for all non-GET requests (CSRF), only local redirect targets after login
- [x] Dev fake OAuth portal ported as workspace crate `fublog-portal` (plain HTTP, spec-compliant discovery, HS256 ID tokens)
- [x] Deactivating users from the admin view (switch per user; ends their sessions immediately, login is refused; admins cannot deactivate themselves)

### Phase 3 — Editing ✅
- [x] New/edit post form (`/posts/post/new`, `/posts/post/{id}/edit`), works without JS too; tags as chips with autocomplete (prefix match, then `pg_trgm` similarity)
- [x] Live markdown preview via datastar (form posted debounced, `#preview` patched)
- [x] Attachments: uploaded immediately (type detected from magic bytes: png/jpeg/gif/webp/bmp, mp3/wav/ogg; no SVG), sha256 dedup into `file`; insert at cursor via button, drag of the attachment card, or by dropping files onto the text area
- [x] Delete post (with confirmation), migration `0003` adds `ON DELETE CASCADE` to `post_tag`/`attachment`
- [x] Markdown pipeline (`markdown.rs`): comrak (GFM), syntect highlighting emitting highlight.js class names (one stylesheet — the TS gradient themes — for old and new posts), Kroki diagrams (cached, embedded as SVG `<img>` so diagram SVGs can't run scripts; `KROKI_URL` configurable), image attribute syntax, `audio:` images, ammonia sanitizing (iframes allowed, inline styles limited to width/height/max-*)

### Phase 4 — Extras ✅
- [x] AI in the editor (`ai_client.rs`, plain reqwest): summary, keywords and image prompts as cards (accept description, add tags, generate key visual → stored as attachment and inserted at the top)
  - Mistral (default provider): chat completions with JSON mode; images via a conversation with the built-in `image_generation` tool (FLUX). Verified with the real API (2026-11-28): the image comes as signed blob-storage URL in the tool execution result (`info.result.url`, valid 1 h), not as `tool_file` as in Mistral's docs — both are supported. Agents are not used (deprecated, and not available for the fumiX organization)
  - OpenAI: models configurable, defaults `gpt-5-mini` / `gpt-image-1`
  - OpenAI only tested against a local mock
- [x] SMTP notification to all active admins on registration (`lettre`, same `EMAIL_SMTP_*` variables; STARTTLS optional outside production), connection check at startup
- [x] GitHub sharepic proxy `/api/utility/github-sharepic`, cached per hour with ETag, failed downloads retried at most once a minute
- [x] i18n (de/en from the existing JSON files): `Accept-Language`, plus a language switcher in the navbar (cookie `lang`) — the TS version had the language fixed at build time
- [x] Light/dark toggle (datastar signal, persisted in localStorage)
- [x] Split-flap display on error pages (custom element `static/js/split-flap.js`)
- [x] Font Awesome Free icons (same icons as the Vue client) inlined as SVG (`icons/`, `icons.rs`)

### Phase 5 — Cutover ✅
- [x] Dockerfile (multi-stage with cargo-chef, debian slim runtime, non-root, health check via `fublog --health-check`), `/health` endpoint, compose example in `docker/compose/`
- [x] Verify against a copy of the production DB (dump of 2026-11-28, Postgres 15.1, 14 TypeORM migrations):
  adoption + migrations 0002/0003 run (0003 replaced the TypeORM-named FKs), all 9 posts and 29 files served,
  every image/audio URL in the stored HTML resolves, search matches Postgres FTS (`german` config),
  re-saving every post through the editor keeps markdown, tags and attachments (only trailing spaces of
  title/description are trimmed), create/delete with cascade, admin page with the 5 GitLab users,
  GitLab discovery (`gitlab.fumix.net`, RS256, S256 PKCE) and authorize redirect; stored `oauth_id`s are
  the OIDC `sub`, as used by the Rust login. Not testable locally: a real GitLab login (needs the client secret)
- [x] Integration tests for routes (`sqlx::test`, fresh DB per test): reading, drafts, search, files, share image, languages, editor incl. permissions, CSRF, user administration, migrations/TypeORM adoption
- [x] CI (GitHub Actions: fmt, clippy `-D warnings`, tests with Postgres service; publishes `<repo>-app` and `<repo>-postgres` images to GHCR on `main`/tags)
- [x] Deployment to the Hetzner server (2026-11-28, stock `postgres:18` with `default_text_search_config=pg_catalog.german`); production runs the Rust version only

### Phase 6 — Writing from outside the browser ✅
Goal: write articles locally (editor, Claude Code) and publish them from the terminal.
- [x] Personal access tokens (`api_token`, migration `0004`): created/revoked on `/profile/tokens`, shown once, only the SHA-256 is stored, `last_used_at`; accepted as `Authorization: Bearer` for `/api/…` only
- [x] JSON API `/api/v1` ([docs/API.md](docs/API.md)): posts (list, get, create, replace), file upload/lookup by hash, render check (diagram errors, unknown file hashes), tags with counts, AI image generation
- [x] Publishing a draft sets the post's date to the publication date (API and web editor)
- [x] Kroki error messages without stack traces and repetitions
- [x] `fublog-cli` (workspace crate): markdown files with TOML front matter, local images uploaded on push (only if missing), `check`/`push`/`publish`/`pull`/`list`/`tags`/`image`/`whoami`, refuses to overwrite posts changed in the web editor; config via env, `.fublog.toml` or `~/.config/fublog/config.toml` (`token_command` for `pass`)
- [x] Claude Code skill [`skills/blog-article`](skills/blog-article/SKILL.md): idea → outline → draft → check → push → publish → LinkedIn text

Later, if needed:
- [ ] Scheduled publishing (`publish_at`), so prepared articles go online on a fixed weekday
- [ ] Remote MCP server as thin layer over the API, for writing from claude.ai / mobile
- [ ] Posting to LinkedIn automatically (needs a LinkedIn app with "Share on LinkedIn")
- [ ] Release binaries of `fublog-cli` in CI

## Fixed along the way (bugs of the TS version)

- `POST /api/admin/users/roles/:id` had no authentication at all; `GET /api/admin/users` had inverted permission logic
- Search input went unescaped into `to_tsquery` (syntax errors on `&`, `:` …)
- Single post endpoint ignored draft visibility
- Usernames: digits were rejected although the message allows them, only the first space became a dot
- `GET /api/posts/delete/:id` had no authentication at all (and was a GET)
- `/api/posts/:id/og-image` ignored draft visibility (leaked titles of drafts)
- Server-side rendering prefixed *every* image URL with `/api/file/`, breaking external images; now only file hashes are mapped
- WAV detection (`RIFF`) also matched WebP images
- Plain (no-JS) form submits send CRLF line breaks; markdown/description are normalized to LF like the TS data
- Changed on purpose: authors can edit/delete their own posts only while they have the WRITER role (TS: always), so the editor's helper endpoints have consistent permissions

## URL compatibility

Public URLs of the Vue app are kept so existing links keep working:
`/posts`, `/posts/post/{id}`, `/posts/post/new`, `/posts/post/{id}/edit`, `/login`,
`/administration`, `/api/file/{sha256}`, `/api/posts/{id}/og-image`, `/api/utility/github-sharepic`.
