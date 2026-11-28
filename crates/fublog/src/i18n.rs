//! Translations, using the JSON message files of the Vue client.

use std::{collections::HashMap, sync::LazyLock};

use axum::{extract::FromRequestParts, http::request::Parts};
use time::PrimitiveDateTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    De,
    En,
}

type Messages = HashMap<String, String>;

static MESSAGES: LazyLock<[Messages; 2]> =
    LazyLock::new(|| [load(include_str!("../i18n/de.json")), load(include_str!("../i18n/en.json"))]);

fn load(json: &str) -> Messages {
    fn flatten(prefix: &str, value: &serde_json::Value, out: &mut Messages) {
        match value {
            serde_json::Value::Object(map) => {
                for (k, v) in map {
                    let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                    flatten(&key, v, out);
                }
            }
            serde_json::Value::String(s) => {
                out.insert(prefix.to_string(), s.clone());
            }
            other => {
                out.insert(prefix.to_string(), other.to_string());
            }
        }
    }
    let value: serde_json::Value = serde_json::from_str(json).expect("invalid i18n JSON");
    let mut out = Messages::new();
    flatten("", &value, &mut out);
    out
}

impl Locale {
    pub fn code(self) -> &'static str {
        match self {
            Locale::De => "de",
            Locale::En => "en",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "de" => Some(Locale::De),
            "en" => Some(Locale::En),
            _ => None,
        }
    }

    /// The other language (for the language switcher).
    pub fn other(self) -> Self {
        match self {
            Locale::De => Locale::En,
            Locale::En => Locale::De,
        }
    }

    /// Picks the first supported language of an `Accept-Language` header (default: German).
    pub fn from_accept_language(header: Option<&str>) -> Self {
        header
            .into_iter()
            .flat_map(|h| h.split(','))
            .map(|lang| lang.split(';').next().unwrap_or("").trim().to_ascii_lowercase())
            .find_map(|lang| match lang.split('-').next() {
                Some("de") => Some(Locale::De),
                Some("en") => Some(Locale::En),
                _ => None,
            })
            .unwrap_or(Locale::De)
    }

    /// Translates `key`, falling back to the other language and finally to the key itself.
    pub fn t(self, key: &str) -> String {
        let [de, en] = &*MESSAGES;
        let (primary, fallback) = match self {
            Locale::De => (de, en),
            Locale::En => (en, de),
        };
        primary.get(key).or_else(|| fallback.get(key)).cloned().unwrap_or_else(|| key.to_string())
    }

    /// Translates `key` and replaces placeholders like `{query}` or `{ count }`.
    pub fn t_with(self, key: &str, args: &[(&str, &str)]) -> String {
        let mut s = self.t(key);
        for (name, value) in args {
            s = s.replace(&format!("{{{name}}}"), value).replace(&format!("{{ {name} }}"), value);
        }
        s
    }

    pub fn format_date(self, dt: &PrimitiveDateTime) -> String {
        let d = dt.date();
        match self {
            Locale::De => format!("{:02}.{:02}.{}", d.day(), u8::from(d.month()), d.year()),
            Locale::En => format!("{}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day()),
        }
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Locale {
    type Rejection = std::convert::Infallible;

    /// The language chosen with the language switcher (cookie), otherwise from `Accept-Language`.
    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let cookie = parts
            .headers
            .get_all(axum::http::header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .find_map(|c| c.trim().strip_prefix("lang=").and_then(Locale::from_code));
        if let Some(locale) = cookie {
            return Ok(locale);
        }
        let header = parts.headers.get(axum::http::header::ACCEPT_LANGUAGE).and_then(|v| v.to_str().ok());
        Ok(Locale::from_accept_language(header))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_language() {
        assert_eq!(Locale::from_accept_language(Some("en-US,en;q=0.9,de;q=0.8")), Locale::En);
        assert_eq!(Locale::from_accept_language(Some("fr-FR, de-AT;q=0.5")), Locale::De);
        assert_eq!(Locale::from_accept_language(None), Locale::De);
    }

    #[test]
    fn translations_with_fallback() {
        assert_eq!(Locale::En.t("nav.posts"), "All Posts");
        assert_eq!(Locale::En.t_with("search.noResults", &[("query", "x")]), "No results for \"x\".");
        assert_eq!(Locale::De.t("does.not.exist"), "does.not.exist");
    }
}
