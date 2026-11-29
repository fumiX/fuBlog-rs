-- Personal access tokens for the JSON API (`Authorization: Bearer <token>`), e.g. for the command line
-- client. Like session tokens, only the SHA-256 hash of the token is stored.
CREATE TABLE api_token (
    id           BIGSERIAL PRIMARY KEY,
    user_id      BIGINT NOT NULL REFERENCES "user" (id) ON DELETE CASCADE,
    name         VARCHAR(100) NOT NULL,
    token_hash   BYTEA NOT NULL UNIQUE,
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_used_at TIMESTAMPTZ
);
CREATE INDEX api_token_user_id_idx ON api_token (user_id);
