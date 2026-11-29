---
name: blog-article
description: Write, revise or publish a fuBlog article with fublog-cli. Use when drafting a blog post from an idea, pushing a draft, adding diagrams or a key visual, publishing, or writing the LinkedIn post for an article.
---

# Blog article

Articles live as `articles/<yyyy-mm-dd>-<slug>/index.md`, with their images in the same directory. Ideas are in `ideas/`. `fublog-cli` syncs an article with the blog; `fublog-cli <command> --help` documents every command.

## Steps

1. **Choose the idea.** Take the idea the user names, or propose two or three from `ideas/` with a one-line angle each and let the user pick. Done when the user has confirmed one.
2. **Outline.** Write the title, a teaser (`description`, 1–2 sentences) and the section headings with one line each. Done when the user has approved the outline.
3. **Draft.** Create the directory and `index.md` (format below) and write the full text. Add a diagram wherever a flow, architecture or sequence is easier to see than to read. Run `fublog-cli check <file>`; done when it prints `ok`.
4. **Push the draft.** `fublog-cli push <file>` and give the user the printed URL to read the draft in the browser (they are logged in there). Revise and push again as long as they ask for changes. If push reports that the post was changed on the blog, the user edited it in the web editor: run `fublog-cli pull <id> --dir <article dir> --force` and continue from their version. Never use `push --force` unless the user asks for it.
5. **Key visual** (when the user wants one). `fublog-cli image "<prompt>" -o <article dir>/keyvisual` and put the image first in the text. The share image (og:image) shows the first image of the post.
6. **Publish** only when the user says so: `fublog-cli publish <file>`. Done when it prints the public URL and the share image URL.
7. **LinkedIn post.** Write it in the article's language: a hook in the first line, 3–5 short paragraphs on what the reader takes away, the article URL, 3–5 hashtags. The user posts it themselves; the URL's preview card comes from the share image.
8. **Mark the idea done.** Move or annotate the idea file in `ideas/` with the article URL.

## Article format

```markdown
+++
title = "Title"
description = "Teaser shown in the list of posts and in link previews"
tags = ["Rust", "Web"]
draft = true
+++
Text…
```

- `fublog-cli` adds `id` and `synced_at` after the first push; they connect the file to the post, so leave them as they are.
- Reuse existing tags: `fublog-cli tags <term>` shows matching tags with their usage.
- Images: `![Alt text](keyvisual.png)`, relative to `index.md`; push uploads them. Size: `![Alt text{width=60%}](diagram.png)`. Audio: `![audio:Title](file.mp3)`.
- Diagrams are fenced code blocks with the language `diagram-<type>`, rendered by Kroki, e.g. `diagram-mermaid`, `diagram-plantuml`, `diagram-graphviz`, `diagram-c4plantuml`, `diagram-excalidraw`. `fublog-cli check` reports diagrams that fail to render.
- Code blocks with a language (```` ```rust ````) are highlighted.

## Style

<!-- Adapt to your voice: language, tone, length, audience. -->
- German, informal "ihr/du"; technical audience (developers, tech leads).
- 800–1500 words; one idea per article, made concrete with a real example or code from our projects.
- Headings as statements of the point, not as labels.
