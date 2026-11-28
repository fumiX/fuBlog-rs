# syntax=docker/dockerfile:1
# fuBlog: a single binary with all templates, styles and static files embedded.
#   docker build -t fublog-app .
# Configuration via environment variables, see README.md.

FROM rust:1-trixie AS chef
RUN cargo install cargo-chef --locked
WORKDIR /build

# Dependency recipe (changes only when Cargo.toml/Cargo.lock change, so the dependency layer is cached)
FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /build/recipe.json recipe.json
RUN cargo chef cook --release --locked --recipe-path recipe.json -p fublog
COPY . .
# Version shown in the footer (e.g. git tag or commit), can also be set at runtime with APP_VERSION
ARG FUBLOG_GIT_VERSION
ENV FUBLOG_GIT_VERSION=${FUBLOG_GIT_VERSION}
RUN cargo build --release --locked -p fublog

FROM debian:trixie-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home fublog
COPY --from=builder /build/target/release/fublog /usr/local/bin/fublog
USER fublog
ENV SERVER_PORT=5000 \
    RUST_LOG=info
EXPOSE 5000
HEALTHCHECK --interval=30s --timeout=10s --start-period=30s CMD ["fublog", "--health-check"]
CMD ["fublog"]
