-- Baseline: equivalent of all TypeORM migrations of the TypeScript fuBlog
-- up to and including SnakeCaseMigration1682586239582.
--
-- On a database previously managed by TypeORM this migration is NOT executed,
-- but only marked as applied (see `db::adopt_typeorm_database`).

CREATE EXTENSION IF NOT EXISTS pg_trgm;

CREATE TYPE user_roles_enum AS ENUM ('ADMIN', 'WRITER', 'EDITOR');
CREATE TYPE oauth_account_type_enum AS ENUM ('FAKE', 'GITLAB', 'GOOGLE');

CREATE TABLE "user" (
    id                  BIGSERIAL PRIMARY KEY,
    full_name           VARCHAR,
    email               VARCHAR NOT NULL UNIQUE,
    username            VARCHAR(64) NOT NULL UNIQUE,
    roles               user_roles_enum[] NOT NULL,
    profile_picture_url TEXT,
    is_active           BOOLEAN NOT NULL
);

CREATE TABLE post (
    id             BIGSERIAL PRIMARY KEY,
    title          VARCHAR NOT NULL,
    description    VARCHAR,
    markdown       VARCHAR,
    sanitized_html VARCHAR,
    created_at     TIMESTAMP NOT NULL,
    updated_at     TIMESTAMP,
    created_by_id  BIGINT NOT NULL CONSTRAINT post_user_created_by_fk REFERENCES "user" (id),
    updated_by_id  BIGINT CONSTRAINT post_user_updated_by_fk REFERENCES "user" (id),
    draft          BOOLEAN NOT NULL DEFAULT FALSE
);

CREATE TABLE oauth_account (
    id       BIGSERIAL PRIMARY KEY,
    oauth_id VARCHAR(128) NOT NULL,
    user_id  BIGINT NOT NULL REFERENCES "user" (id),
    type     oauth_account_type_enum NOT NULL,
    domain   TEXT NOT NULL
);
CREATE INDEX oauth_account_type_domain_idx ON oauth_account (type, domain);

CREATE TABLE file (
    sha256      CHAR(43) PRIMARY KEY CHECK (sha256 ~ '^[0-9a-zA-Z_-]{43}'),
    binary_data BYTEA NOT NULL,
    mime_type   VARCHAR NOT NULL CHECK (mime_type ~ '^[a-z]+/[a-z.+-]+')
);
COMMENT ON COLUMN file.sha256 IS 'SHA256 sum of the binary data';

CREATE TABLE attachment (
    id          BIGSERIAL PRIMARY KEY,
    filename    VARCHAR(255) NOT NULL,
    post_id     BIGINT NOT NULL CONSTRAINT attachment_post_fk REFERENCES post (id),
    file_sha256 CHAR(43) NOT NULL REFERENCES file (sha256)
);
CREATE INDEX attachment_post_ind ON attachment (post_id);

CREATE TABLE tag (
    id   BIGSERIAL PRIMARY KEY,
    name VARCHAR NOT NULL UNIQUE
);

CREATE TABLE post_tag (
    post_id BIGINT NOT NULL CONSTRAINT post_tag_post_fk REFERENCES post (id),
    tag_id  BIGINT NOT NULL CONSTRAINT post_tag_tag_fk REFERENCES tag (id),
    CONSTRAINT post_tag_combination_unique UNIQUE (post_id, tag_id)
);

CREATE VIEW search_posts AS
(
select id as post_id,
       setweight(to_tsvector(coalesce(title, '')), 'A') ||
       setweight(to_tsvector(coalesce(description, '')), 'B') ||
       setweight(to_tsvector(coalesce(markdown, '')), 'C') ||
       setweight(to_tsvector(coalesce((select string_agg(name, ' ')
                                       from tag t
                                       where t.id in (select tag_id from post_tag where post_id = post.id)), '')), 'A')
           as post_tsv
from post);
