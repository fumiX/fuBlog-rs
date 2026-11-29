//! Font Awesome Free 6 icons (CC BY 4.0, see `icons/LICENSE.txt`), inlined as SVG.
//! The same icons as in the Vue client. Usage in templates: `{{ crate::icons::icon("trash")|safe }}`.

use std::{collections::HashMap, sync::LazyLock};

macro_rules! icon_sources {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../icons/", $name, ".svg")))),*]
    };
}

const SOURCES: &[(&str, &str)] = icon_sources!(
    "arrow-left",
    "book-open-reader",
    "check",
    "clock",
    "copy",
    "eraser",
    "face-sad-tear",
    "file-import",
    "github",
    "image",
    "key",
    "language",
    "magnifying-glass",
    "music",
    "pen-to-square",
    "pencil",
    "plus",
    "question",
    "right-from-bracket",
    "trash",
    "up-right-from-square",
    "upload",
    "user",
    "user-slash",
    "wand-magic-sparkles",
    "xmark",
);

static ICONS: LazyLock<HashMap<&'static str, String>> = LazyLock::new(|| {
    SOURCES
        .iter()
        .map(|(name, svg)| {
            // drop the license comment (kept in the source files) and add attributes for inline use
            let svg = match (svg.find("<!--"), svg.find("-->")) {
                (Some(start), Some(end)) => format!("{}{}", &svg[..start], &svg[end + 3..]),
                _ => svg.to_string(),
            };
            let svg = svg.trim().replacen("<svg ", r#"<svg class="icon" aria-hidden="true" fill="currentColor" "#, 1);
            (*name, svg)
        })
        .collect()
});

/// The inline SVG of an icon (empty for unknown names).
pub fn icon(name: &str) -> &'static str {
    match ICONS.get(name) {
        Some(svg) => svg,
        None => {
            debug_assert!(false, "unknown icon {name}");
            ""
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_inlined_without_comment() {
        let svg = icon("trash");
        assert!(svg.starts_with(r#"<svg class="icon" aria-hidden="true" fill="currentColor" xmlns="#), "{svg}");
        assert!(!svg.contains("<!--") && svg.ends_with("</svg>"));
    }

    /// Every `icon("…")` used in a template must exist.
    #[test]
    fn all_icons_used_in_templates_exist() {
        fn visit(dir: &std::path::Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    visit(&path, out);
                } else {
                    out.push(std::fs::read_to_string(path).unwrap());
                }
            }
        }
        let mut templates = Vec::new();
        visit(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("templates"), &mut templates);
        let mut used = 0;
        for t in &templates {
            for part in t.split("icon(\"").skip(1) {
                let name = part.split('"').next().unwrap();
                assert!(ICONS.contains_key(name), "unknown icon {name}");
                used += 1;
            }
        }
        assert!(used > 0);
    }
}
