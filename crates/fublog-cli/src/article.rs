//! A post as local markdown file with TOML front matter:
//!
//! ```text
//! +++
//! title = "Title"
//! description = "Teaser shown in the list of posts"
//! tags = ["Rust", "Web"]
//! draft = true
//! # written by fublog-cli
//! id = 17
//! synced_at = "2026-11-29T10:00:00Z"
//! +++
//! The text, with images as ![alt](keyvisual.jpg) next to the file.
//! ```

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use toml_edit::{Array, DocumentMut, value};

const DELIMITER: &str = "+++";

pub struct Article {
    pub path: PathBuf,
    front: DocumentMut,
    pub body: String,
}

impl Article {
    pub fn load(path: &Path) -> anyhow::Result<Article> {
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        Self::parse(path, &text)
    }

    pub fn parse(path: &Path, text: &str) -> anyhow::Result<Article> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text).replace("\r\n", "\n");
        let Some(rest) = text.strip_prefix(&format!("{DELIMITER}\n")) else {
            bail!("{}: the file must start with TOML front matter between +++ lines", path.display());
        };
        let (front, body) = if let Some(front) = rest.strip_prefix(&format!("{DELIMITER}\n")) {
            ("", front)
        } else {
            match rest.find(&format!("\n{DELIMITER}\n")) {
                Some(end) => (&rest[..end + 1], &rest[end + DELIMITER.len() + 2..]),
                None if rest.ends_with(&format!("\n{DELIMITER}")) => (&rest[..rest.len() - DELIMITER.len()], ""),
                None => bail!("{}: front matter is not closed by a +++ line", path.display()),
            }
        };
        let front: DocumentMut =
            front.parse().with_context(|| format!("{}: invalid TOML in the front matter", path.display()))?;
        Ok(Article { path: path.to_path_buf(), front, body: body.to_string() })
    }

    /// A new article (e.g. downloaded from the blog).
    pub fn new(path: PathBuf, title: &str, description: &str, tags: &[String], draft: bool, body: String) -> Article {
        let mut front = DocumentMut::new();
        front["title"] = value(title);
        front["description"] = value(description);
        front["tags"] = value(tags.iter().collect::<Array>());
        front["draft"] = value(draft);
        Article { path, front, body }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        std::fs::write(&self.path, self.to_text()).with_context(|| format!("cannot write {}", self.path.display()))
    }

    pub fn to_text(&self) -> String {
        format!("{DELIMITER}\n{}{DELIMITER}\n{}", self.front, self.body)
    }

    /// Directory of the file, relative image paths are resolved against it.
    pub fn dir(&self) -> &Path {
        self.path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
    }

    fn str_field(&self, key: &str) -> anyhow::Result<Option<String>> {
        match self.front.get(key) {
            None => Ok(None),
            Some(item) => match item.as_str() {
                Some(s) => Ok(Some(s.to_string())),
                None => bail!("{}: `{key}` must be a string", self.path.display()),
            },
        }
    }

    pub fn title(&self) -> anyhow::Result<String> {
        self.str_field("title")?
            .filter(|t| !t.trim().is_empty())
            .with_context(|| format!("{}: `title` is missing in the front matter", self.path.display()))
    }

    pub fn description(&self) -> anyhow::Result<String> {
        Ok(self.str_field("description")?.unwrap_or_default())
    }

    pub fn tags(&self) -> anyhow::Result<Vec<String>> {
        let Some(item) = self.front.get("tags") else { return Ok(Vec::new()) };
        let array =
            item.as_array().with_context(|| format!("{}: `tags` must be an array of strings", self.path.display()))?;
        array
            .iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
            .with_context(|| format!("{}: `tags` must be an array of strings", self.path.display()))
    }

    /// Posts are drafts unless the front matter says `draft = false`.
    pub fn draft(&self) -> anyhow::Result<bool> {
        match self.front.get("draft") {
            None => Ok(true),
            Some(item) => {
                item.as_bool().with_context(|| format!("{}: `draft` must be true or false", self.path.display()))
            }
        }
    }

    pub fn id(&self) -> anyhow::Result<Option<i64>> {
        match self.front.get("id") {
            None => Ok(None),
            Some(item) => item
                .as_integer()
                .map(Some)
                .with_context(|| format!("{}: `id` must be the number of the post", self.path.display())),
        }
    }

    pub fn synced_at(&self) -> anyhow::Result<Option<String>> {
        self.str_field("synced_at")
    }

    pub fn set_draft(&mut self, draft: bool) {
        self.front["draft"] = value(draft);
    }

    /// Remembers which post on the blog this file belongs to, and its state at the last push/pull.
    pub fn set_synced(&mut self, id: i64, synced_at: &str) {
        if self.front.get("id").is_none() {
            self.front["id"] = value(id);
            if let Some(mut key) = self.front.key_mut("id") {
                key.leaf_decor_mut().set_prefix("# written by fublog-cli, don't change\n");
            }
        } else {
            self.front["id"] = value(id);
        }
        self.front["synced_at"] = value(synced_at);
    }
}

/// An image or audio reference `![alt](url …)` in the text.
#[derive(Debug, PartialEq, Eq)]
pub struct ImageRef {
    /// Byte range of the URL in the text
    pub start: usize,
    pub end: usize,
    pub url: String,
}

/// All image references outside of code blocks (fenced with ``` or ~~~).
pub fn image_refs(markdown: &str) -> Vec<ImageRef> {
    let mut refs = Vec::new();
    let mut fence: Option<&str> = None;
    let mut offset = 0;
    for line in markdown.split_inclusive('\n') {
        let trimmed = line.trim_start();
        match fence {
            Some(f) if trimmed.starts_with(f) => fence = None,
            Some(_) => {}
            None if trimmed.starts_with("```") => fence = Some("```"),
            None if trimmed.starts_with("~~~") => fence = Some("~~~"),
            None => refs.extend(line_image_refs(line, offset)),
        }
        offset += line.len();
    }
    refs
}

fn line_image_refs(line: &str, offset: usize) -> Vec<ImageRef> {
    let mut refs = Vec::new();
    let mut pos = 0;
    while let Some(i) = line[pos..].find("![") {
        let alt_start = pos + i + 2;
        let Some(j) = line[alt_start..].find("](") else { break };
        let mut start = alt_start + j + 2;
        start += line[start..].len() - line[start..].trim_start().len();
        let angle = line[start..].starts_with('<');
        if angle {
            start += 1;
        }
        let len = line[start..]
            .find(|c: char| if angle { c == '>' } else { c.is_whitespace() || c == ')' })
            .unwrap_or(line.len() - start);
        if len > 0 {
            refs.push(ImageRef {
                start: offset + start,
                end: offset + start + len,
                url: line[start..start + len].to_string(),
            });
        }
        pos = start + len;
    }
    refs
}

/// Whether a reference points to a local file (not a URL, absolute path or file hash of the blog).
pub fn is_local_path(url: &str) -> bool {
    !url.contains("://")
        && !url.starts_with('/')
        && !url.starts_with("data:")
        && !url.starts_with('#')
        && (url.contains('.') || url.contains('/'))
}

/// Replaces the URLs of the given references (ordered by position) with new values.
pub fn replace_refs(markdown: &str, replacements: &[(&ImageRef, String)]) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut last = 0;
    for (r, new) in replacements {
        out.push_str(&markdown[last..r.start]);
        out.push_str(new);
        last = r.end;
    }
    out.push_str(&markdown[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARTICLE: &str = "+++\ntitle = \"Hallo\"\n# Kommentar\ntags = [\"Rust\"]\n+++\nText\n";

    #[test]
    fn front_matter() {
        let mut a = Article::parse(Path::new("a/index.md"), ARTICLE).unwrap();
        assert_eq!(a.title().unwrap(), "Hallo");
        assert_eq!(a.tags().unwrap(), vec!["Rust"]);
        assert!(a.draft().unwrap(), "drafts by default");
        assert_eq!(a.id().unwrap(), None);
        assert_eq!(a.body, "Text\n");
        assert_eq!(a.dir(), Path::new("a"));

        a.set_synced(17, "2026-11-29T10:00:00Z");
        a.set_draft(false);
        let text = a.to_text();
        assert!(text.contains("# Kommentar\n"), "comments are kept: {text}");
        let b = Article::parse(Path::new("x.md"), &text).unwrap();
        assert_eq!((b.id().unwrap(), b.draft().unwrap(), b.body.as_str()), (Some(17), false, "Text\n"));
        assert_eq!(b.synced_at().unwrap().as_deref(), Some("2026-11-29T10:00:00Z"));
        assert_eq!(Article::parse(Path::new("x.md"), &b.to_text()).unwrap().to_text(), b.to_text());
    }

    #[test]
    fn front_matter_errors() {
        assert!(Article::parse(Path::new("x.md"), "no front matter").is_err());
        assert!(Article::parse(Path::new("x.md"), "+++\ntitle = \"x\"\n").is_err());
        assert!(Article::parse(Path::new("x.md"), "+++\ntitle = \"x\"\n+++").unwrap().body.is_empty());
        let a = Article::parse(Path::new("x.md"), "+++\r\ntitle = 3\r\ntags = [1]\r\n+++\r\nx").unwrap();
        assert!(a.title().is_err() && a.tags().is_err());
        assert!(Article::parse(Path::new("x.md"), "+++\n+++\nx").unwrap().title().is_err());
    }

    #[test]
    fn finds_images_outside_code() {
        let md =
            "![a](a.png) and ![b{width=50%}](<img/b c.jpg> \"Titel\")\n```\n![no](x.png)\n```\n![c](abcdefghijkl)\n";
        let urls: Vec<String> = image_refs(md).into_iter().map(|r| r.url).collect();
        assert_eq!(urls, vec!["a.png", "img/b c.jpg", "abcdefghijkl"]);

        let refs = image_refs(md);
        let replaced = replace_refs(md, &[(&refs[0], "HASH1".into()), (&refs[1], "HASH2".into())]);
        assert!(
            replaced.starts_with("![a](HASH1) and ![b{width=50%}](<HASH2> \"Titel\")\n```\n![no](x.png)"),
            "{replaced}"
        );
    }

    #[test]
    fn local_paths() {
        assert!(is_local_path("a.png") && is_local_path("img/a") && is_local_path("../x.jpg"));
        assert!(
            !is_local_path("https://e.com/a.png") && !is_local_path("/api/file/x") && !is_local_path("abcdefghijkl")
        );
    }
}
