//! Small helpers.

/// Percent-encodes everything except unreserved URL characters (RFC 3986).
pub fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub const USERNAME_MIN_LEN: usize = 3;
pub const USERNAME_MAX_LEN: usize = 32;

fn is_username_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// 3 to 32 characters, only `a-z`, `A-Z`, `0-9` and `._-`.
pub fn is_valid_username(username: &str) -> bool {
    (USERNAME_MIN_LEN..=USERNAME_MAX_LEN).contains(&username.len()) && username.chars().all(is_username_char)
}

/// Derives a username suggestion from a nickname or full name, e.g. `Jürgen Groß` → `juergen.gross`.
pub fn convert_to_username(input: &str) -> Option<String> {
    use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
    let replaced = input
        .trim()
        .replace(['Ä', 'ä'], "ae")
        .replace(['Ö', 'ö'], "oe")
        .replace(['Ü', 'ü'], "ue")
        .replace(['ẞ', 'ß'], "ss");
    let username: String = replaced
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .map(|c| if c.is_whitespace() { '.' } else { c })
        .filter(|c| is_username_char(*c))
        .collect::<String>()
        .to_lowercase()
        .chars()
        .take(USERNAME_MAX_LEN)
        .collect();
    (username.len() >= USERNAME_MIN_LEN).then_some(username)
}

#[cfg(test)]
mod tests {
    #[test]
    fn usernames() {
        use super::{convert_to_username, is_valid_username};
        assert_eq!(convert_to_username("Jürgen Groß").as_deref(), Some("juergen.gross"));
        assert_eq!(convert_to_username("Señor Ñandú 2").as_deref(), Some("senor.nandu.2"));
        assert_eq!(convert_to_username("李"), None);
        assert_eq!(convert_to_username(&"a".repeat(50)).map(|s| s.len()), Some(32));
        assert!(is_valid_username("ada_l.2"));
        assert!(!is_valid_username("ab"));
        assert!(!is_valid_username("ada lovelace"));
    }

    #[test]
    fn urlencode() {
        assert_eq!(super::urlencode("a b/ö&8!06"), "a%20b%2F%C3%B6%268%2106");
    }
}
