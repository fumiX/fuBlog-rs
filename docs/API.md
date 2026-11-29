# JSON API

Base path `/api/v1`. Used by [`fublog-cli`](../crates/fublog-cli), usable with any HTTP client.

## Authentication

```
Authorization: Bearer fublog_…
```

Personal access tokens are created and revoked on `/profile/tokens` (only for users who may write
or edit posts). A token has exactly the permissions of its user; deactivating the user disables
its tokens. Tokens are accepted for `/api/…` only, never for the HTML pages. The session cookie works,
too (same-origin requests only).

## Errors

JSON with the HTTP status: `{"error": "Invalid post", "details": ["title must not be empty"]}`
(`details` only for validation errors, 422).

## Endpoints

| | | |
|---|---|---|
| `GET` | `/me` | user and permissions of the token |
| `GET` | `/posts?page=1&per_page=20` | posts visible to the user, newest first, incl. own drafts (all drafts for editors) |
| `GET` | `/posts/{id}` | one post with `markdown` and `attachments` |
| `POST` | `/posts` | create a post → 201 |
| `PUT` | `/posts/{id}` | replace a post completely (title, text, tags, attachments, draft) |
| `POST` | `/files` | upload a file (raw request body, max. 25 MB) → 201 `{sha256, mime_type, size}` |
| `GET` | `/files/{sha256}` | file metadata, 404 if the blog doesn't have it |
| `POST` | `/render` | `{"markdown": "…", "html": false}` → warnings (and HTML) without saving |
| `GET` | `/tags?q=&limit=` | tags with their number of posts; with `q` matching tags (prefix, then similar) |
| `POST` | `/images` | `{"prompt": "…"}` → generates an image with the AI provider, stores it → 201 like `/files`; 501 without AI provider |

Files are served at `/api/file/{sha256}` (any prefix of at least 10 characters works, too).

### Posts

Request body of `POST /posts` and `PUT /posts/{id}`:

```json
{
  "title": "Title",
  "description": "Teaser",
  "markdown": "Text with ![image](<sha256>)",
  "draft": true,
  "tags": ["Rust", "Web"],
  "attachments": [{"sha256": "<43 characters>", "filename": "keyvisual.png"}]
}
```

- `draft` defaults to `true`. Publishing a draft (`draft` from true to false) sets the post's date to now.
- Tags are trimmed and deduplicated (case-insensitive), max. 30 of max. 64 characters.
- Attachments are the files listed in the editor. Images in the text reference files by hash
  (prefix); the share image (`og_image_url`) shows the first image of the text.
- Permissions: creating needs the WRITER role; changing a post needs the EDITOR role, or WRITER for own posts.

Response (also of `GET /posts/{id}`):

```json
{
  "id": 18, "title": "…", "description": "…", "draft": true,
  "created_at": "2026-11-29T10:17:35.6Z", "created_by": "Bob", "updated_at": "…",
  "tags": ["Rust"], "url": "https://…/posts/post/18", "og_image_url": "https://…/api/posts/18/og-image",
  "can_edit": true, "markdown": "…", "attachments": [{"sha256": "…", "filename": "…", "mime_type": "image/png"}],
  "warnings": {
    "diagram_errors": [{"index": 0, "kind": "mermaid", "message": "Kroki: 400 …"}],
    "unknown_files": ["<hash without a (unique) file>"]
  }
}
```

`warnings` (only after saving, only if there are any) don't stop saving: failed diagrams are shown as
error message in the post, unknown files as broken images.
