//! Markdown → sanitized HTML, ported from `markdown-converter-common.ts`.
//!
//! - GitHub flavoured markdown (tables, strikethrough, autolinks, task lists), raw HTML allowed
//! - Code blocks highlighted with syntect, emitting highlight.js class names, so posts rendered by the
//!   TypeScript version (stored HTML with `hljs-*` classes) and new posts share one stylesheet
//! - ```` ```diagram-<type> ```` code blocks are rendered by [Kroki](https://kroki.io) to SVG
//! - Images: a src that looks like a file hash (prefix) points to `/api/file/{hash}`, `![audio:name](…)`
//!   becomes an audio player, size/class attributes via `![alt{width=300px,class=x}](…)` or
//!   `![alt](… "title|width:300px|maxWidth:400px")`
//! - The result is sanitized with ammonia (iframes allowed for embedded videos)

use std::{
    collections::HashMap,
    fmt::{self, Write as _},
    sync::{Arc, LazyLock, Mutex},
};

use base64::Engine as _;
use comrak::{
    Arena, Options,
    adapters::{SyntaxHighlightMeta, SyntaxHighlighterAdapter},
    nodes::{NodeHtmlBlock, NodeValue},
    options::Plugins,
};
use syntect::{
    easy::ScopeRangeIterator,
    parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet},
    util::LinesWithEndings,
};

use crate::util::html_escape;

/// Diagram types supported by Kroki with SVG output (the markdown code block language is `diagram-<id>`).
const KROKI_DIAGRAM_TYPES: &[&str] = &[
    "actdiag",
    "blockdiag",
    "bpmn",
    "bytefield",
    "c4plantuml",
    "ditaa",
    "erd",
    "excalidraw",
    "graphviz",
    "mermaid",
    "nomnoml",
    "nwdiag",
    "packetdiag",
    "pikchr",
    "plantuml",
    "rackdiag",
    "seqdiag",
    "structurizr",
    "svgbob",
    "vega",
    "vegalite",
    "wavedrom",
];
const DIAGRAM_PREFIX: &str = "diagram-";
const KROKI_CACHE_SIZE: usize = 256;

/// Renders markdown, fetching diagrams from Kroki (results are cached in memory).
pub struct MarkdownRenderer {
    http: reqwest::Client,
    kroki_url: String,
    cache: Mutex<HashMap<(String, String), Arc<str>>>,
}

struct Diagram {
    kind: String,
    source: String,
}

/// Result of [`MarkdownRenderer::render_checked`].
pub struct Rendered {
    pub html: String,
    pub diagram_errors: Vec<DiagramError>,
}

/// A diagram that Kroki could not render (it is shown as error message in the post).
#[derive(Debug, serde::Serialize)]
pub struct DiagramError {
    /// Position of the diagram among the diagrams of the post (0-based)
    pub index: usize,
    pub kind: String,
    pub message: String,
}

impl MarkdownRenderer {
    pub fn new(http: reqwest::Client, kroki_url: String) -> Self {
        MarkdownRenderer { http, kroki_url: kroki_url.trim_end_matches('/').to_string(), cache: Mutex::default() }
    }

    pub async fn render(&self, markdown: &str) -> String {
        self.render_checked(markdown).await.html
    }

    /// Renders markdown and also reports the diagrams that could not be rendered.
    pub async fn render_checked(&self, markdown: &str) -> Rendered {
        let placeholder = format!("fublog-diagram-{:016x}", rand::random::<u64>());
        let (mut html, diagrams) = to_sanitized_html(markdown, &placeholder);
        let rendered = futures::future::join_all(diagrams.iter().map(|d| self.diagram(d))).await;
        let mut diagram_errors = Vec::new();
        for (i, (d, result)) in diagrams.iter().zip(rendered).enumerate() {
            let diagram_html = match result {
                Ok(html) => html,
                Err(e) => {
                    let message = e.to_string();
                    let html = format!(r#"<pre class="diagram-error">{}</pre>"#, html_escape(&message));
                    diagram_errors.push(DiagramError { index: i, kind: d.kind.clone(), message });
                    html
                }
            };
            html = html.replace(&format!("<p>{placeholder}-{i}</p>"), &diagram_html);
        }
        Rendered { html, diagram_errors }
    }

    /// The diagram as `<img>` with an SVG data URL. Using an image (instead of inlining the SVG) means
    /// that scripts inside the SVG can never run, so the SVG does not need to be sanitized.
    async fn diagram(&self, d: &Diagram) -> anyhow::Result<String> {
        let key = (d.kind.clone(), d.source.clone());
        if let Some(html) = self.cache.lock().expect("cache lock").get(&key) {
            return Ok(html.to_string());
        }
        let svg = self.fetch_svg(d).await.inspect_err(|e| tracing::warn!("Kroki diagram failed: {e}"))?;
        let data = base64::engine::general_purpose::STANDARD.encode(svg);
        let html: Arc<str> = format!(
            r#"<p><img class="diagram" src="data:image/svg+xml;base64,{data}" alt="{} diagram"></p>"#,
            html_escape(&d.kind)
        )
        .into();
        let mut cache = self.cache.lock().expect("cache lock");
        if cache.len() >= KROKI_CACHE_SIZE {
            cache.clear();
        }
        cache.insert(key, html.clone());
        Ok(html.to_string())
    }

    async fn fetch_svg(&self, d: &Diagram) -> anyhow::Result<Vec<u8>> {
        let url = format!("{}/{}/svg/{}", self.kroki_url, d.kind, kroki_encode(&d.source));
        let res = self.http.get(url).send().await?;
        let status = res.status();
        let body = res.bytes().await?;
        if !status.is_success() {
            anyhow::bail!("Kroki: {status} {}", kroki_error_message(&String::from_utf8_lossy(&body)));
        }
        Ok(body.to_vec())
    }
}

/// The relevant part of a Kroki error: without JavaScript stack traces, and only once
/// (Kroki repeats the message of the diagram tool).
fn kroki_error_message(body: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in body.lines().map(str::trim_end) {
        if line.trim_start().starts_with("at ") {
            continue;
        }
        // the repetition starts one line earlier (its first line lacks the "Error 400: " prefix)
        if lines.len() > 2 && line == lines[1] {
            lines.pop();
            break;
        }
        lines.push(line);
    }
    let message = lines.join("\n");
    message.trim().chars().take(2000).collect()
}

/// deflate (zlib) + base64url, as expected by Kroki GET requests
fn kroki_encode(source: &str) -> String {
    use std::io::Write as _;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    encoder.write_all(source.as_bytes()).expect("writing to Vec");
    let compressed = encoder.finish().expect("writing to Vec");
    base64::engine::general_purpose::URL_SAFE.encode(compressed)
}

fn options() -> Options<'static> {
    let mut o = Options::default();
    o.extension.strikethrough = true;
    o.extension.table = true;
    o.extension.autolink = true;
    o.extension.tasklist = true;
    o.render.r#unsafe = true; // raw HTML is allowed, the output is sanitized afterwards
    o
}

/// Converts markdown to sanitized HTML. Diagrams are replaced by `<p>{placeholder}-{index}</p>`.
fn to_sanitized_html(markdown: &str, placeholder: &str) -> (String, Vec<Diagram>) {
    let options = options();
    let arena = Arena::new();
    let root = comrak::parse_document(&arena, markdown, &options);
    let mut diagrams = Vec::new();

    for node in root.descendants().collect::<Vec<_>>() {
        let replacement = match &node.data().value {
            NodeValue::CodeBlock(block) => {
                let lang = block.info.split_whitespace().next().unwrap_or("");
                match lang.strip_prefix(DIAGRAM_PREFIX).filter(|k| KROKI_DIAGRAM_TYPES.contains(k)) {
                    Some(kind) => {
                        let html = format!("<p>{placeholder}-{}</p>\n", diagrams.len());
                        diagrams.push(Diagram { kind: kind.to_string(), source: block.literal.clone() });
                        Some(NodeValue::HtmlBlock(NodeHtmlBlock::new(html)))
                    }
                    None => None,
                }
            }
            NodeValue::Image(link) => {
                let alt: String = node
                    .descendants()
                    .skip(1)
                    .filter_map(|n| match &n.data().value {
                        NodeValue::Text(t) => Some(t.to_string()),
                        NodeValue::Code(c) => Some(c.literal.clone()),
                        _ => None,
                    })
                    .collect();
                Some(NodeValue::HtmlInline(image_html(&link.url, &link.title, &alt)))
            }
            _ => None,
        };
        if let Some(value) = replacement {
            let new = arena.alloc(value.into());
            node.insert_before(new);
            node.detach();
        }
    }

    let mut plugins = Plugins::default();
    plugins.render.codefence_syntax_highlighter = Some(&*HIGHLIGHTER);
    let mut html = String::new();
    comrak::format_html_with_plugins(root, &options, &mut html, &plugins).expect("writing to String");
    (SANITIZER.clean(&html).to_string(), diagrams)
}

/// The file hash of the first attached image in the text (e.g. the key visual), if any.
pub fn first_image_hash(markdown: &str) -> Option<String> {
    file_references(markdown).into_iter().find_map(|(hash, is_audio)| (!is_audio).then_some(hash))
}

/// All file hashes (prefixes) referenced by images and audio players, in order, with duplicates.
/// The flag tells whether it is an audio player (`![audio:…](…)`).
pub fn file_references(markdown: &str) -> Vec<(String, bool)> {
    let arena = Arena::new();
    let root = comrak::parse_document(&arena, markdown, &options());
    root.descendants()
        .filter_map(|node| {
            let NodeValue::Image(link) = &node.data().value else { return None };
            let is_audio = node.first_child().is_some_and(|c| match &c.data().value {
                NodeValue::Text(t) => t.starts_with("audio:"),
                _ => false,
            });
            is_file_hash(&link.url).then(|| (link.url.clone(), is_audio))
        })
        .collect()
}

/// A file hash (prefix) as used for attachments: base64url, 10 to 43 characters.
pub fn is_file_hash(s: &str) -> bool {
    (10..=43).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn image_html(url: &str, title: &str, alt: &str) -> String {
    let src = if is_file_hash(url) { format!("/api/file/{url}") } else { url.to_string() };

    if let Some(name) = alt.strip_prefix("audio:") {
        let mime = src.strip_prefix("data:").and_then(|d| d.split(';').next()).filter(|m| m.starts_with("audio/"));
        let type_attr = mime.map(|m| format!(r#" type="{}""#, html_escape(m))).unwrap_or_default();
        return format!(
            r#"<audio controls title="{}"><source src="{}"{type_attr}>Your browser does not support the audio element.</audio>"#,
            html_escape(name),
            html_escape(&src)
        );
    }

    #[derive(Default)]
    struct Attrs {
        width: String,
        height: String,
        max_width: String,
        max_height: String,
        class: String,
    }
    impl Attrs {
        fn set(&mut self, key: &str, value: &str) {
            let target = match key {
                "width" => &mut self.width,
                "height" => &mut self.height,
                "maxWidth" => &mut self.max_width,
                "maxHeight" => &mut self.max_height,
                "class" => &mut self.class,
                _ => return,
            };
            *target = value.trim().to_string();
        }
    }
    let mut attrs = Attrs::default();

    // title|width:300px|height:200px|maxWidth:400px|maxHeight:300px|class:my-class
    let mut title_parts = title.split('|');
    let title = title_parts.next().unwrap_or("");
    for part in title_parts {
        if let Some((key, value)) = part.split_once(':') {
            attrs.set(key, value);
        }
    }

    // alt{width=300px,height=200px,maxWidth=400px,maxHeight=300px,class=my-class}
    let mut alt = alt.to_string();
    if let Some(open) = alt.find('{')
        && let Some(close) = alt[open..].find('}').map(|c| open + c)
        && close > open + 1
    {
        for attr in alt[open + 1..close].split(',') {
            if let Some((key, value)) = attr.split_once('=') {
                attrs.set(key, value);
            }
        }
        alt.truncate(open);
    }

    let mut html = format!(r#"<img src="{}" alt="{}""#, html_escape(&src), html_escape(&alt));
    if !title.is_empty() {
        let _ = write!(html, r#" title="{}""#, html_escape(title));
    }
    if !attrs.class.is_empty() {
        let _ = write!(html, r#" class="{}""#, html_escape(&attrs.class));
    }
    let styles: Vec<String> = [
        ("width", &attrs.width),
        ("height", &attrs.height),
        ("max-width", &attrs.max_width),
        ("max-height", &attrs.max_height),
    ]
    .into_iter()
    .filter(|(_, v)| !v.is_empty())
    .map(|(k, v)| format!("{k}: {v}"))
    .collect();
    if !styles.is_empty() {
        let _ = write!(html, r#" style="{}""#, html_escape(&styles.join("; ")));
    }
    html.push('>');
    html
}

static SANITIZER: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
    let mut b = ammonia::Builder::default();
    b.add_tags(["iframe", "audio", "source", "input"])
        .add_generic_attributes(["class", "title"])
        .add_tag_attributes(
            "iframe",
            ["src", "width", "height", "allow", "allowfullscreen", "frameborder", "scrolling"],
        )
        .add_tag_attributes("audio", ["controls"])
        .add_tag_attributes("source", ["src", "type"])
        .add_tag_attributes("img", ["style"])
        .add_tag_attributes("input", ["type", "checked", "disabled"])
        .add_tag_attributes("th", ["align"])
        .add_tag_attributes("td", ["align"])
        .filter_style_properties(["width", "height", "max-width", "max-height"].into())
        .add_url_schemes(["data"])
        // data URLs only for images and audio, never for links or iframes
        .attribute_filter(|element, attribute, value| {
            let is_data = value.trim_start().get(..5).is_some_and(|s| s.eq_ignore_ascii_case("data:"));
            let allowed = !is_data
                || (element == "img" && attribute == "src" && value.trim_start()[5..].starts_with("image/"))
                || (element == "source" && attribute == "src" && value.trim_start()[5..].starts_with("audio/"));
            allowed.then(|| value.into())
        });
    b
});

// ---------------------------------------------------------------------------------------------------------------------
// Syntax highlighting with highlight.js compatible class names

static HIGHLIGHTER: LazyLock<Highlighter> =
    LazyLock::new(|| Highlighter { syntaxes: two_face::syntax::extra_newlines() });

struct Highlighter {
    syntaxes: SyntaxSet,
}

/// Maps TextMate scopes (most specific first) to highlight.js classes.
const SCOPE_CLASSES: &[(&str, &str)] = &[
    ("comment", "comment"),
    ("string.regexp", "regexp"),
    ("string", "string"),
    ("constant.numeric", "number"),
    ("constant.character.escape", "subst"),
    ("constant", "literal"),
    ("keyword.operator", ""),
    ("keyword", "keyword"),
    ("storage.type", "keyword"),
    ("storage.modifier", "keyword"),
    ("entity.name.tag", "name"),
    ("entity.other.attribute-name", "attr"),
    ("entity.name", "title"),
    ("support.function", "built_in"),
    ("support.type", "type"),
    ("support.class", "type"),
    ("support.constant", "literal"),
    ("variable.parameter", "params"),
    ("variable.language", "literal"),
    ("meta.annotation", "meta"),
    ("meta.attribute", "meta"),
    ("meta.preprocessor", "meta"),
    ("markup.heading", "section"),
    ("markup.bold", "strong"),
    ("markup.italic", "emphasis"),
    ("markup.inserted", "addition"),
    ("markup.deleted", "deletion"),
    ("markup.underline.link", "link"),
    ("markup.quote", "quote"),
    ("markup.list", "bullet"),
];

static SCOPE_SELECTORS: LazyLock<Vec<(Scope, &'static str)>> =
    LazyLock::new(|| SCOPE_CLASSES.iter().map(|(s, c)| (Scope::new(s).expect("valid scope"), *c)).collect());

fn hljs_class(stack: &ScopeStack) -> &'static str {
    for scope in stack.as_slice().iter().rev() {
        if let Some((_, class)) = SCOPE_SELECTORS.iter().find(|(selector, _)| selector.is_prefix_of(*scope)) {
            return class;
        }
    }
    ""
}

impl Highlighter {
    fn syntax(&self, lang: &str, code: &str) -> Option<&SyntaxReference> {
        let lang = match lang.to_ascii_lowercase().as_str() {
            "" => return self.syntaxes.find_syntax_by_first_line(code),
            "ts" | "typescript" => "TypeScript".to_string(),
            "shell" | "sh" | "zsh" => "bash".to_string(),
            "vue" | "html" => "html".to_string(),
            other => other.to_string(),
        };
        self.syntaxes.find_syntax_by_token(&lang).or_else(|| self.syntaxes.find_syntax_by_name(&lang))
    }

    fn highlight(&self, out: &mut dyn fmt::Write, syntax: &SyntaxReference, code: &str) -> fmt::Result {
        let mut state = ParseState::new(syntax);
        let mut stack = ScopeStack::new();
        let mut open: &str = "";
        for line in LinesWithEndings::from(code) {
            let Ok(ops) = state.parse_line(line, &self.syntaxes) else {
                if !open.is_empty() {
                    out.write_str("</span>")?;
                }
                return out.write_str(&html_escape(line));
            };
            for (range, op) in ScopeRangeIterator::new(&ops, line) {
                let _ = stack.apply(op);
                if range.is_empty() {
                    continue;
                }
                let class = hljs_class(&stack);
                if class != open {
                    if !open.is_empty() {
                        out.write_str("</span>")?;
                    }
                    if !class.is_empty() {
                        write!(out, r#"<span class="hljs-{class}">"#)?;
                    }
                    open = class;
                }
                out.write_str(&html_escape(&line[range]))?;
            }
        }
        if !open.is_empty() {
            out.write_str("</span>")?;
        }
        Ok(())
    }
}

impl SyntaxHighlighterAdapter for Highlighter {
    fn write_highlighted(&self, out: &mut dyn fmt::Write, meta: &SyntaxHighlightMeta<'_>) -> fmt::Result {
        match self.syntax(meta.lang, meta.code) {
            Some(syntax) => self.highlight(out, syntax, meta.code),
            None => out.write_str(&html_escape(meta.code)),
        }
    }

    fn write_pre_tag(
        &self,
        out: &mut dyn fmt::Write,
        _meta: &SyntaxHighlightMeta<'_>,
        _attributes: std::collections::BTreeMap<&str, std::borrow::Cow<'_, str>>,
    ) -> fmt::Result {
        out.write_str("<pre>")
    }

    fn write_code_tag(
        &self,
        out: &mut dyn fmt::Write,
        meta: &SyntaxHighlightMeta<'_>,
        _attributes: std::collections::BTreeMap<&str, std::borrow::Cow<'_, str>>,
    ) -> fmt::Result {
        // same classes as marked-highlight in the TypeScript version
        if meta.lang.is_empty() {
            out.write_str(r#"<code class="hljs">"#)
        } else {
            write!(out, r#"<code class="hljs language-{}">"#, html_escape(meta.lang))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(md: &str) -> String {
        to_sanitized_html(md, "PH").0
    }

    #[test]
    fn images_with_hashes_and_attributes() {
        let html = render(r#"![Cat{width=300px,class=round}](abcdefghij1234 "Title|maxHeight:20em")"#);
        assert!(html.contains(r#"src="/api/file/abcdefghij1234""#), "{html}");
        assert!(html.contains(r#"alt="Cat""#), "{html}");
        assert!(html.contains(r#"title="Title""#), "{html}");
        assert!(html.contains(r#"class="round""#), "{html}");
        assert!(html.contains(r#"style="width:300px;max-height:20em""#), "{html}");

        let html = render("![x](https://example.com/a.png)");
        assert!(html.contains(r#"src="https://example.com/a.png""#), "{html}");
    }

    #[test]
    fn audio() {
        let html = render("![audio:Song](abcdefghij1234)");
        assert!(html.contains("<audio controls"), "{html}");
        assert!(html.contains(r#"<source src="/api/file/abcdefghij1234">"#), "{html}");
    }

    #[test]
    fn sanitizes() {
        let html = render(
            "<script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n\n[a](javascript:alert(1))\n\n\
             <a href=\"data:text/html,x\">d</a>\n\n<iframe src=\"https://www.youtube.com/embed/x\" allowfullscreen></iframe>",
        );
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("onerror"), "{html}");
        assert!(!html.contains("javascript:"), "{html}");
        assert!(!html.contains("data:text"), "{html}");
        assert!(html.contains(r#"<iframe src="https://www.youtube.com/embed/x" allowfullscreen"#), "{html}");
        assert!(!html.contains("<img src=\"x\" onerror"), "{html}");
    }

    #[test]
    fn style_is_restricted() {
        let html = render(r#"<img src="a.png" style="width: 10px; background: url(x)">"#);
        assert!(html.contains(r#"style="width:10px""#) && !html.contains("background"), "{html}");
    }

    #[test]
    fn code_is_highlighted_with_hljs_classes() {
        let html = render("```rust\nfn main() { let x = \"<b>\"; } // hi\n```");
        assert!(html.contains(r#"<pre><code class="hljs language-rust">"#), "{html}");
        assert!(html.contains(r#"<span class="hljs-keyword">fn</span>"#), "{html}");
        assert!(html.contains(r#"<span class="hljs-string">"&lt;b&gt;"</span>"#), "{html}");
        assert!(html.contains(r#"<span class="hljs-comment">// hi"#), "{html}");
        let html = render("```\n<b>plain</b>\n```");
        assert!(html.contains("&lt;b&gt;plain"), "{html}");
    }

    #[test]
    fn diagrams_become_placeholders() {
        let (html, diagrams) = to_sanitized_html("a\n\n```diagram-graphviz\ndigraph { a -> b }\n```\n", "PH");
        assert!(html.contains("<p>PH-0</p>"), "{html}");
        assert_eq!(diagrams.len(), 1);
        assert_eq!(diagrams[0].kind, "graphviz");
        // unknown diagram types are just code
        let (_, diagrams) = to_sanitized_html("```diagram-foo\nx\n```\n", "PH");
        assert!(diagrams.is_empty());
    }

    #[test]
    fn first_image() {
        let md =
            "Text ![x](https://e.com/a.png)\n\n![audio:Song](aaaaaaaaaaaa)\n\n![Bild](bbbbbbbbbbbb) ![c](cccccccccccc)";
        assert_eq!(first_image_hash(md).as_deref(), Some("bbbbbbbbbbbb"));
        assert_eq!(first_image_hash("no images"), None);
    }

    #[test]
    fn kroki_errors_are_shortened() {
        let body = "Error 400: SyntaxError: Parse error on line 1:\ngraph LR; x\n---^\nExpecting 'SEMI'\n\
                    SyntaxError: Parse error on line 1:\ngraph LR; x\n---^\nExpecting 'SEMI'\n    at Worker._convert (worker.js:91:15)\n";
        assert_eq!(
            kroki_error_message(body),
            "Error 400: SyntaxError: Parse error on line 1:\ngraph LR; x\n---^\nExpecting 'SEMI'"
        );
        assert_eq!(kroki_error_message("Error 400: unknown diagram type"), "Error 400: unknown diagram type");
    }

    #[test]
    fn kroki_encoding() {
        // example from the Kroki documentation
        assert_eq!(kroki_encode("digraph G {Hello->World}"), "eNpLyUwvSizIUHBXqPZIzcnJ17ULzy_KSakFAGxACMY=");
    }
}
