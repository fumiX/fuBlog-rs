-- Server-side sessions (the TypeScript version kept the OAuth ID token in the browser).
-- Only the SHA-256 hash of the session token (sent as cookie) is stored.
CREATE TABLE session (
    token_hash BYTEA PRIMARY KEY,
    user_id    BIGINT REFERENCES "user" (id) ON DELETE CASCADE,
    data       JSONB NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX session_expires_at_idx ON session (expires_at);
CREATE INDEX session_user_id_idx ON session (user_id);
