# fuBlog (Rust)

Rewrite of [fuBlog](https://github.com/fumiX/fuBlog) in Rust:
[axum](https://github.com/tokio-rs/axum) server, [askama](https://github.com/askama-rs/askama) templates
and [datastar](https://data-star.dev) for interactivity. It runs on the **same Postgres schema** as the
TypeScript version. See [PLAN.md](PLAN.md) for the migration status.

## Development

Requirements: Rust (edition 2024), Docker with the Compose plugin.

```bash
docker compose up -d                       # Postgres on :5020, mailhog on :5040/:5041
NODE_ENV=development cargo run -p fublog   # http://localhost:5000
cargo run -p fublog-portal                 # fake OAuth login on http://localhost:5030 (dev only)
cargo test --workspace                     # needs the dev Postgres (see below)
```

In development mode a `FAKE` login provider pointing to the portal is configured automatically.
The portal lets you log in as any existing `FAKE` account or as a new user.
To make yourself admin, either set `OAUTH_ADMIN_*` (see below) before the first registration, or run
`UPDATE "user" SET roles = '{ADMIN}' WHERE username = '…'` in the dev database.

All assets (compiled SCSS, datastar, Bootstrap JS, images, fonts) are embedded into the binary.
The SCSS theme in `crates/fublog/scss` is compiled with [grass](https://github.com/connorskees/grass)
in `build.rs` against the vendored Bootstrap 5.3.3 sources in `vendor/bootstrap`.

### Tests

`cargo test --workspace` runs unit tests and integration tests. The integration tests
(`crates/fublog/src/integration_tests.rs`) send requests through the complete router against a real
Postgres: `sqlx::test` creates a temporary database per test. `DATABASE_URL` comes from
`.cargo/config.toml` (the dev database of `docker-compose.yml`); the user needs permission to create databases.

### CI and Docker image

GitHub Actions (`.github/workflows/build.yml`) checks formatting, runs clippy and all tests (with a
Postgres service). Pushes to `main` and tags `vX.Y.Z` publish the Docker image
`ghcr.io/fumix/fublog-rs-app` (tags `main`, `X.Y.Z`, `X.Y`, `sha-…`) and the Postgres images with locale
`ghcr.io/fumix/fublog-rs-postgres` (as in the TypeScript version).

```bash
docker build -t fublog-app .   # multi-stage build, runtime image: debian slim + the binary, runs as non-root
```

The container listens on port 5000 and has a health check (`fublog --health-check` → `GET /health`,
which also checks the database). `docker/compose/` contains an example setup with Postgres and an `.env` template.

### Database

Any Postgres from 15 on works; production runs the stock `postgres:18` image. Two things matter:

- **Search** uses `to_tsvector`/`to_tsquery` without a configuration name, so it depends on the server's
  `default_text_search_config`. The old de_DE cluster had `german`; on a stock image set it explicitly,
  as the example Compose file does: `postgres -c default_text_search_config=pg_catalog.german`
  (or `ALTER DATABASE fublog SET default_text_search_config = 'pg_catalog.german'`). The locale images
  `ghcr.io/fumix/fublog-rs-postgres` are not needed for that.
- **Moving an existing database** of the TypeScript version: `pg_dump -U fublog -d fublog --no-privileges`
  and load the dump into an empty database owned by `fublog` (for example by mounting it into the
  Postgres image's `/docker-entrypoint-initdb.d`). On its first start fuBlog adopts it: it marks its
  baseline migration as applied and adds what it needs (`session` table, cascading foreign keys).

## Configuration

Environment variables, same names as in the TypeScript version:

| Variable | Default |
|---|---|
| `NODE_ENV` | anything but `development` means production |
| `SERVER_PORT` | `5000` |
| `CLIENT_BASE_URL` | `http://localhost:$SERVER_PORT` (public URL of the blog) |
| `DATABASE_URL` | built from `DATABASE_HOST` (`localhost`), `DATABASE_PORT` (`5020`), `DATABASE_USER` (`fublog`), `DATABASE_PASSWORD`, `DATABASE_NAME` (`fublog`) |
| `APP_IMPRINT_LABEL` / `APP_IMPRINT_URL` | imprint link in the footer |
| `APP_MAIN_WEBSITE_LABEL` / `APP_MAIN_WEBSITE_URL` | extra link in the navbar |
| `APP_GITHUB_REPOSITORY_SLUG` | e.g. `fumiX/fuBlog`, shows the GitHub link in the footer |
| `KROKI_URL` | Kroki server for ```` ```diagram-… ```` code blocks, default `https://kroki.io` |
| `OAUTH_<TYPE>[_<N>]_CLIENT_ID` / `_CLIENT_SECRET` / `_ISSUER` | login providers, `TYPE` is `GOOGLE`, `GITLAB` or `FAKE` (dev only); `ISSUER` is the provider's domain, defaults to `accounts.google.com` / `gitlab.com` / `localhost:5030` |
| `OAUTH_REDIRECT_URI` | `$CLIENT_BASE_URL/login` (register this URL at the provider) |
| `OAUTH_ADMIN_EMAIL` / `OAUTH_ADMIN_ISSUER` / `OAUTH_ADMIN_TYPE` | set all three to make the first registering user with this login an ADMIN |
| `EMAIL_SMTP_HOST` / `EMAIL_SMTP_FROM` | SMTP server and sender for the notification about new users (both needed, otherwise no emails) |
| `EMAIL_SMTP_SECURITY` / `EMAIL_SMTP_PORT` | `TLS` (default, port 465) or `STARTTLS` (port 587; required in production, optional in development, e.g. mailhog on port 5041) |
| `EMAIL_SMTP_USER` / `EMAIL_SMTP_PASSWORD` | SMTP login |
| `MISTRAL_API_KEY` | enables AI summary, tags and key visuals in the editor with Mistral (images by FLUX via the `image_generation` tool of the conversations API) |
| `MISTRAL_MODEL` / `MISTRAL_IMAGE_MODEL` / `MISTRAL_BASE_URL` | `mistral-medium-latest` / `mistral-medium-latest` / `https://api.mistral.ai/v1` |
| `OPENAI_API_KEY` | the same with OpenAI |
| `OPENAI_MODEL` / `OPENAI_IMAGE_MODEL` / `OPENAI_BASE_URL` | `gpt-5-mini` / `gpt-image-1` / `https://api.openai.com/v1` (the TS version's `gpt-3.5-turbo` and DALL·E 2 are retired) |
| `AI_PROVIDER` | `mistral` or `openai`, only needed if both keys are set (default: Mistral) |
| `RUST_LOG` | log filter, default `info,fublog=debug` |

## Writing posts from the command line

`fublog-cli` keeps posts as local markdown files with TOML front matter and syncs them with the blog
through its [JSON API](docs/API.md). Write in any editor (or let Claude Code write), keep the
articles in git, and push drafts or publish from the terminal.

```bash
cargo install --path crates/fublog-cli
```

Create an access token on `<blog>/profile/tokens` (click your name in the navbar; only users who may
write posts get one). Configure the blog and the token, e.g. in `~/.config/fublog/config.toml`:

```toml
url = "https://blog.example.com"
token_command = "pass show fublog/token"   # or: token = "fublog_…"
```

`FUBLOG_URL` / `FUBLOG_TOKEN` override it; a `.fublog.toml` in the current directory or a parent
(e.g. in the repository of the articles) does too.

```text
articles/2026-12-01-rust-rewrite/
  index.md          +++ title, description, tags, draft +++ followed by markdown
  keyvisual.png     referenced as ![Key visual](keyvisual.png)
```

| Command | |
|---|---|
| `fublog-cli check <file>` | front matter, local images and diagrams (rendered by the blog), without saving |
| `fublog-cli push <file>` | uploads new images, saves the post (a draft unless `draft = false`), writes `id`/`synced_at` into the file |
| `fublog-cli publish <file>` | the same, and publishes |
| `fublog-cli pull <id>` | downloads a post with its attachments into `post-<id>/` |
| `fublog-cli list`, `tags [term]`, `whoami` | |
| `fublog-cli image "<prompt>" -o keyvisual` | generates an image with the blog's AI provider |

Images are uploaded only when the blog doesn't have them yet (files are stored by SHA-256), and
`push` refuses to overwrite a post that was changed in the web editor since the last push/pull.
Publishing a draft sets the post's date to the publication date (also in the web editor).

For writing with Claude Code, copy [`skills/blog-article`](skills/blog-article/SKILL.md) into
`.claude/skills/` of the repository of the articles and adapt its style section and directory layout.

## Switching an existing installation over

Point the Rust version at the existing database. On startup it detects the TypeORM `migrations`
table. If the last TypeORM migration (`SnakeCaseMigration1682586239582`) is present, the baseline
migration is marked as applied and nothing gets executed. Older databases are refused: upgrade them
with the TypeScript version first.

The later migrations only *add* things (e.g. the `session` table), so the TypeScript version keeps
working on the same database. Users have to log in again after the switch, because the TS version
kept its login tokens in the browser.
