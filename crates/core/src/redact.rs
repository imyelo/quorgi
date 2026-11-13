//! The one place identifiers are rewritten before text leaves the process.
//!
//! Provider errors quote provider responses, and a provider may echo back whatever
//! was sent to it. Everything that can carry such text — a snapshot's `error`, the
//! JSON envelope, stderr, a `--verbose` diagnostic — passes through this module.
//!
//! Two mechanisms complement each other:
//!
//! - a [`Redactor`] carries the exact secrets a caller already holds, so the value
//!   it just sent is removed wherever it reappears;
//! - a structural pass catches the shapes that are recognisable on their own:
//!   `Bearer` credentials, cookies, API keys, JWT-shaped tokens, email addresses,
//!   and long mixed-case token-like runs.
//!
//! The structural pass is deliberately conservative about anything that could be a
//! filesystem path component: a credential path has to survive into diagnostics
//! (C24). Missing an unusual token shape is possible; printing a credential is not
//! acceptable, so the exact secrets a caller knows about are always removed first.

/// What a replaced token, a JWT or an `Authorization` value becomes.
pub const TOKEN_PLACEHOLDER: &str = "[redacted-token]";
/// What an email address becomes.
pub const EMAIL_PLACEHOLDER: &str = "[redacted-email]";
/// What a cookie header's value becomes.
pub const COOKIE_PLACEHOLDER: &str = "[redacted-cookie]";
/// What an API key becomes.
pub const KEY_PLACEHOLDER: &str = "[redacted-key]";

/// Shortest value worth carrying as a known secret. Anything shorter is far more
/// likely to be a word the text legitimately contains.
const MIN_KNOWN_SECRET: usize = 8;
/// Shortest token-like run the structural pass considers a possible credential.
const MIN_OPAQUE_TOKEN: usize = 20;

/// Rewrites identifiers in `text` using the structural rules alone.
pub fn redact(text: &str) -> String {
    Redactor::new().redact(text)
}

/// Rewrites identifiers in `text`, starting with the exact secrets it is given.
#[derive(Debug, Default)]
pub struct Redactor {
    secrets: Vec<String>,
}

impl Redactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a value that must never be printed, such as the access token just sent.
    pub fn with_secret(mut self, secret: impl Into<String>) -> Self {
        let secret = secret.into();
        if secret.trim().chars().count() >= MIN_KNOWN_SECRET {
            self.secrets.push(secret);
        }
        self
    }

    /// The text with every identifier replaced by its placeholder.
    pub fn redact(&self, text: &str) -> String {
        let mut known = text.to_string();
        for secret in &self.secrets {
            if known.contains(secret.as_str()) {
                known = known.replace(secret.as_str(), TOKEN_PLACEHOLDER);
            }
        }
        scrub(&known)
    }
}

/// Which identifier a keyword introduces, and what its value becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keyword {
    Bearer,
    Token,
    Cookie,
    Key,
}

impl Keyword {
    fn placeholder(self) -> &'static str {
        match self {
            Self::Bearer | Self::Token => TOKEN_PLACEHOLDER,
            Self::Cookie => COOKIE_PLACEHOLDER,
            Self::Key => KEY_PLACEHOLDER,
        }
    }
}

fn keyword(run: &str) -> Option<Keyword> {
    match run.to_ascii_lowercase().as_str() {
        "bearer" => Some(Keyword::Bearer),
        "authorization" | "access_token" | "refresh_token" | "id_token" | "token" => {
            Some(Keyword::Token)
        }
        "cookie" | "set-cookie" => Some(Keyword::Cookie),
        "api_key" | "api-key" | "apikey" | "x-api-key" | "openai_api_key" => Some(Keyword::Key),
        _ => None,
    }
}

fn is_placeholder(run: &str) -> bool {
    matches!(
        run,
        "redacted-token" | "redacted-email" | "redacted-cookie" | "redacted-key"
    )
}

fn is_scheme(run: &str) -> bool {
    run.eq_ignore_ascii_case("bearer") || run.eq_ignore_ascii_case("basic")
}

/// Characters that end a run rather than continue one.
fn is_delimiter(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '"' | '\''
                | ','
                | ';'
                | '{'
                | '}'
                | '['
                | ']'
                | '('
                | ')'
                | '<'
                | '>'
                | ':'
                | '|'
                | '\\'
        )
}

/// Whether the run at `run` is followed by `:` or `=`, possibly behind whitespace
/// and quotes. This is what distinguishes a JSON key from the word "token" used as
/// an ordinary value.
fn followed_by_binding(text: &str, from: usize) -> bool {
    text[from..]
        .chars()
        .find(|character| !character.is_whitespace() && !matches!(character, '"' | '\''))
        .is_some_and(|character| matches!(character, ':' | '='))
}

/// Whether the run is followed by something that looks like a value, which is how
/// `Bearer <token>` is recognised without treating the word "bearer" in prose as a
/// keyword.
fn followed_by_value(text: &str, from: usize) -> bool {
    text[from..]
        .chars()
        .find(|character| !character.is_whitespace())
        .is_some_and(|character| character.is_ascii_alphanumeric() || character == '[')
}

fn is_email(run: &str) -> bool {
    let run = run.trim_end_matches(['.', '!', '?']);
    let Some((local, domain)) = run.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let Some((host, suffix)) = domain.rsplit_once('.') else {
        return false;
    };
    !host.is_empty() && suffix.len() >= 2 && suffix.chars().all(|c| c.is_ascii_alphabetic())
}

fn is_jwt(run: &str) -> bool {
    if !run.starts_with("eyJ") {
        return false;
    }
    let parts: Vec<&str> = run.split('.').collect();
    parts.len() == 3 && parts.iter().all(|part| !part.is_empty())
}

/// A long run that carries both letters and digits plus at least one capital.
///
/// Requiring a capital keeps filesystem path components — which are commonly all
/// lowercase — readable, while still catching the usual secret shapes.
fn is_opaque(run: &str) -> bool {
    run.chars().count() >= MIN_OPAQUE_TOKEN
        && run
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '+' | '.'))
        && run.chars().any(|c| c.is_ascii_digit())
        && run.chars().any(|c| c.is_ascii_uppercase())
}

fn classify(run: &str) -> Option<&'static str> {
    if is_email(run) {
        return Some(EMAIL_PLACEHOLDER);
    }
    if is_jwt(run) {
        return Some(TOKEN_PLACEHOLDER);
    }
    if run.len() > 3 && (run.starts_with("sk-") || run.starts_with("sk_")) {
        return Some(KEY_PLACEHOLDER);
    }
    if is_opaque(run) {
        return Some(TOKEN_PLACEHOLDER);
    }
    None
}

/// Rewrites runs in place, keeping every separator so the message still reads.
fn scrub(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending: Option<&'static str> = None;
    let mut index = 0;

    while index < text.len() {
        let character = text[index..].chars().next().expect("a character");
        if is_delimiter(character) {
            if character == '\n' {
                pending = None;
            }
            out.push(character);
            index += character.len_utf8();
            continue;
        }

        let start = index;
        let mut end = index;
        while end < text.len() {
            let current = text[end..].chars().next().expect("a character");
            if is_delimiter(current) {
                break;
            }
            end += current.len_utf8();
        }

        let run = &text[start..end];
        index = end;

        if let Some(placeholder) = pending.take() {
            if is_scheme(run) {
                out.push_str(run);
                pending = Some(placeholder);
            } else if is_placeholder(run) {
                out.push_str(run);
            } else {
                out.push_str(placeholder);
            }
            continue;
        }

        if is_placeholder(run) {
            out.push_str(run);
            continue;
        }

        if let Some(introduced) = keyword(run) {
            let binds = match introduced {
                Keyword::Bearer => followed_by_value(text, end),
                _ => followed_by_binding(text, end),
            };
            if binds {
                pending = Some(introduced.placeholder());
            }
            out.push_str(run);
            continue;
        }

        // `cookie=...`, `access_token=...`: the whole pair is one run.
        if let Some((key, value)) = run.split_once('=')
            && let Some(introduced) = keyword(key)
        {
            if value.is_empty() || is_placeholder(value) {
                out.push_str(run);
            } else {
                out.push_str(key);
                out.push('=');
                out.push_str(introduced.placeholder());
            }
            continue;
        }

        match classify(run) {
            Some(placeholder) => out.push_str(placeholder),
            None => out.push_str(run),
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::{
        COOKIE_PLACEHOLDER, EMAIL_PLACEHOLDER, KEY_PLACEHOLDER, Redactor, TOKEN_PLACEHOLDER, redact,
    };

    /// An opaque value with the shape a real credential tends to have.
    fn opaque_token() -> String {
        "Ab3".repeat(9)
    }

    fn jwt() -> String {
        format!("eyJhbGciOiJub25lIn0.{}.c2lnbmF0dXJl", "eyJzdWIiOiIxIn0")
    }

    #[test]
    fn a_known_secret_is_removed_wherever_it_appears() {
        let redactor = Redactor::new().with_secret("redacted-access-token");
        let text = "token redacted-access-token, again redacted-access-token.";

        let redacted = redactor.redact(text);

        assert!(!redacted.contains("redacted-access-token"), "{redacted}");
        assert_eq!(redacted.matches(TOKEN_PLACEHOLDER).count(), 2, "{redacted}");
    }

    #[test]
    fn an_authorization_value_is_replaced_and_the_scheme_is_kept() {
        let token = opaque_token();
        let redacted = redact(&format!("Authorization: Bearer {token}"));

        assert!(redacted.contains("Bearer"), "{redacted}");
        assert!(!redacted.contains(&token), "{redacted}");
        assert!(redacted.contains(TOKEN_PLACEHOLDER), "{redacted}");
    }

    #[test]
    fn a_bare_bearer_value_is_replaced_without_being_judged() {
        let token = "not-a-token-shape-at-all";
        let redacted = redact(&format!("Bearer {token}"));

        assert_eq!(redacted, format!("Bearer {TOKEN_PLACEHOLDER}"));
    }

    #[test]
    fn a_jwt_shaped_run_is_a_token() {
        let token = jwt();
        let redacted = redact(&format!("rejected {token}"));

        assert_eq!(redacted, format!("rejected {TOKEN_PLACEHOLDER}"));
    }

    #[test]
    fn a_long_mixed_case_run_is_a_token() {
        let token = opaque_token();
        let redacted = redact(&format!("echoed {token} back"));

        assert_eq!(redacted, format!("echoed {TOKEN_PLACEHOLDER} back"));
    }

    #[test]
    fn a_cookie_value_is_replaced_and_the_header_name_is_kept() {
        let cookie = format!("session={}", "a1b2c3d4e5f6");
        let redacted = redact(&format!("Cookie: {cookie}"));

        assert!(redacted.starts_with("Cookie:"), "{redacted}");
        assert!(redacted.contains(COOKIE_PLACEHOLDER), "{redacted}");
        assert!(!redacted.contains(&cookie), "{redacted}");
    }

    #[test]
    fn a_json_cookie_key_keeps_its_shape() {
        let redacted = redact(r#"{"cookie":"session=a1b2c3d4e5f6"}"#);

        assert_eq!(redacted, format!(r#"{{"cookie":"{COOKIE_PLACEHOLDER}"}}"#));
    }

    #[test]
    fn an_api_key_is_a_key() {
        let key = format!("sk-live-{}", opaque_token());
        for text in [
            format!("key {key}"),
            format!("api_key = {key}"),
            format!(r#"{{"openai_api_key":"{key}"}}"#),
        ] {
            let redacted = redact(&text);
            assert!(redacted.contains(KEY_PLACEHOLDER), "{text} -> {redacted}");
            assert!(!redacted.contains(&key), "{text} -> {redacted}");
        }
    }

    #[test]
    fn an_email_address_is_an_email() {
        let redacted = redact("contact user@example.com for help");

        assert_eq!(redacted, format!("contact {EMAIL_PLACEHOLDER} for help"));
    }

    #[test]
    fn an_email_at_the_end_of_a_sentence_is_still_an_email() {
        let redacted = redact("written to user@example.com.");

        assert!(redacted.contains(EMAIL_PLACEHOLDER), "{redacted}");
        assert!(!redacted.contains("user@example.com"), "{redacted}");
    }

    #[test]
    fn ordinary_diagnostics_survive_unchanged() {
        for text in [
            "provider returned HTTP 500: internal error",
            "cannot parse credential file /nonexistent/quorgi-test-credential.json",
            "request timed out",
            "credential file /home/owner/.codex/auth.json has no access token",
        ] {
            assert_eq!(redact(text), text);
        }
    }

    #[test]
    fn a_path_segment_full_of_digits_is_not_guessed_to_be_a_token() {
        let path = "/var/folders/8v/tnk0tptn3mb3s08900c6jh7m0000gn/T/.tmpAbC123/auth.json";

        assert_eq!(redact(path), path);
    }

    #[test]
    fn the_word_token_in_prose_does_not_swallow_the_next_word() {
        let redacted = redact(r#"{"type":"token","code":"token_expired"}"#);

        assert_eq!(redacted, r#"{"type":"token","code":"token_expired"}"#);
    }

    #[test]
    fn a_placeholder_is_not_rewritten_twice() {
        let redactor = Redactor::new().with_secret("redacted-access-token");
        let text = format!("Bearer {TOKEN_PLACEHOLDER} and {EMAIL_PLACEHOLDER}");

        assert_eq!(redactor.redact(&text), text);
    }
}
