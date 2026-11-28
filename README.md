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
cargo test
```

All assets (compiled SCSS, datastar, Bootstrap JS, images, fonts) are embedded into the binary.
The SCSS theme in `crates/fublog/scss` is compiled with [grass](https://github.com/connorskees/grass)
in `build.rs` against the vendored Bootstrap 5.3.3 sources in `vendor/bootstrap`.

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
| `RUST_LOG` | log filter, default `info,fublog=debug` |

## Switching an existing installation over

Point the Rust version at the existing database. On startup it detects the TypeORM `migrations`
table. If the last TypeORM migration (`SnakeCaseMigration1682586239582`) is present, the baseline
migration is marked as applied and nothing gets executed. Older databases are refused: upgrade them
with the TypeScript version first.
