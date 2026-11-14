//! The pieces every adapter reads a provider's answer with.
//!
//! Providers disagree about how to spell a number; they agree about what one means.
//! The readers here are deliberately lenient in the same way everywhere: a JSON number
//! and a string holding one are the same value, a non-finite reading is unknown, and
//! one unreadable field costs that field rather than the body.
//!
//! Nothing here is about one provider. Wording of a *diagnostic* stays the adapter's
//! decision, and a cap may differ when a provider has to fit two attempts into one
//! message; this module supplies the mechanics and the shared sentences that were
//! copied into all six adapters when they were written in parallel.

use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use toml_edit::Item;

use quorgi_core::domain::{Account, Amount, Failure, Status, Unit};
use quorgi_core::redact::Redactor;

use crate::http::HttpError;

/// The failure message cap nearly every adapter uses.
///
/// MiniMax keeps its own larger one: a failed fallback has to name two attempts.
pub(crate) const MAX_ERROR_CHARS: usize = 200;

// --- Lenient scalars (PRD C26) ------------------------------------------------

/// A text read as a number, or `None` when it is not one.
///
/// Rust's parser accepts `inf` and `NaN`; a provider sent neither, so both are unknown
/// along with text that does not parse at all.
pub(crate) fn number_text(text: &str) -> Option<f64> {
    let parsed = text.trim().parse::<f64>().ok()?;
    parsed.is_finite().then_some(parsed)
}

/// The parsed numeric value of a JSON scalar, or `None` when it is not a number.
///
/// A string is read as a number because real responses carry values that way; a
/// non-finite result is unknown, never a value.
pub(crate) fn number_value(value: &serde_json::Value) -> Option<f64> {
    match value {
        serde_json::Value::Number(number) => number.as_f64().filter(|number| number.is_finite()),
        serde_json::Value::String(text) => number_text(text),
        _ => None,
    }
}

/// An integral value from the same lenient reading. A fractional or out-of-range
/// number is unknown: seconds and counts are not rounded into something else.
pub(crate) fn whole_value(value: &serde_json::Value) -> Option<f64> {
    number_value(value).filter(|number| number.fract() == 0.0)
}

/// An integral value as `i64`, rejecting fractions and out-of-range readings.
pub(crate) fn integer_value(value: &serde_json::Value) -> Option<i64> {
    whole_value(value).and_then(|number| {
        (number >= i64::MIN as f64 && number <= i64::MAX as f64).then_some(number as i64)
    })
}

/// A numeric field as `f64`: number or numeric string, anything else unknown.
pub(crate) fn lenient_number<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(number_value))
}

/// A duration or count in whole seconds, non-negative and inside `u64`.
pub(crate) fn lenient_seconds<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(whole_value)
        .and_then(|number| (number >= 0.0 && number <= u64::MAX as f64).then_some(number as u64)))
}

/// A whole number as `i64`: an epoch second, a status code, or any other integer field.
pub(crate) fn lenient_integer<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(integer_value))
}

/// A whole number as `u32`, for a field the provider reports as a count of cards.
pub(crate) fn lenient_count<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(whole_value)
        .and_then(|number| (number >= 0.0 && number <= u32::MAX as f64).then_some(number as u32)))
}

/// A text field: a string as sent, a bare number as its decimal form, anything else
/// unknown. A wrong type here must not cost the rest of the body.
pub(crate) fn lenient_text<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::String(text)) => Some(text),
        Some(serde_json::Value::Number(number)) => Some(number.to_string()),
        _ => None,
    })
}

/// A boolean field: a bare boolean, the words `true`/`false`, or a non-zero number.
pub(crate) fn lenient_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::Bool(flag)) => Some(flag),
        Some(serde_json::Value::String(text)) => match text.trim().to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        Some(serde_json::Value::Number(number)) => number.as_f64().map(|number| number != 0.0),
        _ => None,
    })
}

// --- Epoch conversion ---------------------------------------------------------

/// An instant from a seconds epoch. The field says "seconds", so no magnitude guess is
/// made here: zero is 1970, and an out-of-range second is absent.
pub(crate) fn timestamp_from_seconds(seconds: i64) -> Option<Timestamp> {
    Timestamp::from_second(seconds).ok()
}

/// An instant from a milliseconds epoch.
///
/// A non-positive value is a sentinel in the provider APIs that send milliseconds, not
/// an instant, and stays absent.
pub(crate) fn timestamp_from_milliseconds(milliseconds: i64) -> Option<Timestamp> {
    if milliseconds <= 0 {
        return None;
    }
    Timestamp::from_millisecond(milliseconds).ok()
}

/// An RFC 3339 instant as sent. An unreadable value is absent, never replaced by "now".
pub(crate) fn parse_timestamp(text: &str) -> Option<Timestamp> {
    text.parse().ok()
}

// --- Text handling ------------------------------------------------------------

/// A string capped at `max` characters, with the cut marked by an ellipsis.
pub(crate) fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// A redacted, truncated piece of a provider's answer, safe to show a person.
pub(crate) fn redacted_snippet(text: &str, redactor: &Redactor, max: usize) -> String {
    truncate(&redactor.redact(text), max)
}

// --- Account options ----------------------------------------------------------

/// The `options.base_url` an account names, trimmed, when it names one.
///
/// Absence stays the adapter's problem, because the adapters disagree about what it
/// means: NewAPI makes it `misconfigured` (a self-hosted site has no canonical
/// address), MiniMax reads it as "ask only this host, no fallback", and every other
/// adapter substitutes its own default with [`base_url_or`].
pub(crate) fn base_url_override(account: &Account) -> Option<&str> {
    account
        .options
        .get("base_url")
        .and_then(Item::as_str)
        .map(str::trim)
        .filter(|base| !base.is_empty())
}

/// The base URL an account asks for, or the provider's default, without a trailing
/// slash.
pub(crate) fn base_url_or(account: &Account, default: &str) -> String {
    base_url_override(account)
        .unwrap_or(default)
        .trim_end_matches('/')
        .to_string()
}

// --- URLs ---------------------------------------------------------------------

/// One endpoint URL: a configured base joined with the fixed `path` an adapter asks at.
///
/// A trailing slash is not doubled, and a base that already names the endpoint keeps
/// the path once: pasting the full URL and naming the host alone reach the same address.
pub(crate) fn endpoint_url(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    // A path may itself end in a slash (`/api/usage/token/`); the base never does after
    // the trim above, so the comparison uses the path without it.
    let named = path.trim_end_matches('/');
    if base.ends_with(named) {
        base.to_string()
    } else {
        format!("{base}{path}")
    }
}

// --- Failures -----------------------------------------------------------------

/// The statuses that say something beyond "the provider did not answer", with 403
/// optionally grouped with 401.
///
/// A provider that answers 401 for a bad token and 403 for a lapsed plan wants those
/// apart; one where both mean "the credential or the user was refused" groups them.
/// The caller decides which reading its provider uses. `None` leaves the question
/// open, which is what an adapter with a second signal needs.
pub(crate) fn known_status(status: u16, forbidden_is_unauthenticated: bool) -> Option<Status> {
    match status {
        401 => Some(Status::Unauthenticated),
        403 if forbidden_is_unauthenticated => Some(Status::Unauthenticated),
        429 => Some(Status::RateLimited),
        _ => None,
    }
}

/// What an HTTP status means, falling back to `Unavailable` when it says nothing more.
pub(crate) fn classify_status(status: u16, forbidden_is_unauthenticated: bool) -> Status {
    known_status(status, forbidden_is_unauthenticated).unwrap_or(Status::Unavailable)
}

/// The shared shape of a failure that quotes a redacted snippet of the provider's own
/// answer: base message, optional `: snippet`, then the whole message capped.
///
/// The adapter keeps its wording and its caps; only the construction is shared, so no
/// provider can forget to redact, to skip a blank snippet, or to cap the result.
pub(crate) fn failure_with_snippet(
    status: Status,
    mut message: String,
    text: &str,
    redactor: &Redactor,
    snippet_max: usize,
    message_max: usize,
) -> Failure {
    let snippet = redacted_snippet(text, redactor, snippet_max);
    if !snippet.trim().is_empty() {
        message.push_str(": ");
        message.push_str(&snippet);
    }

    Failure {
        status,
        message: truncate(&message, message_max),
    }
}

/// Why a request produced no answer at all, in the wording every adapter but magpie
/// uses. Magpie names the service and the address instead, so it keeps its own.
pub(crate) fn describe_http_error(error: &HttpError, redactor: &Redactor, max: usize) -> String {
    match error {
        HttpError::Timeout => "request timed out".to_string(),
        HttpError::Transport(detail) => {
            truncate(&redactor.redact(&format!("network error: {detail}")), max)
        }
    }
}

/// Where a refusal is recorded, in the form a failure message quotes it.
///
/// A body code that merely repeats the HTTP status adds nothing, so it is left out of
/// the parentheses; one that says something else is named.
pub(crate) fn status_location(status: u16, body_code: Option<i64>) -> String {
    match body_code.filter(|code| *code != i64::from(status)) {
        Some(code) => format!("HTTP {status}, body code {code}"),
        None => format!("HTTP {status}"),
    }
}

/// The sentence a person reads when a provider refuses a request.
///
/// Five adapters say the same three things in the same words and differ only in the
/// noun: what was refused (`subject`), and where the refusal is written (`location`,
/// as built by [`status_location`]). The noun is a parameter and never inferred — "the
/// API key", "the console session", "the access token", "the credential or the user
/// id". Magpie names its own service and explains what a 401 means on loopback, so it
/// keeps its own sentence.
pub(crate) fn refusal_message(status: Status, subject: &str, location: &str) -> String {
    match status {
        Status::Unauthenticated => format!("provider rejected {subject} ({location})"),
        Status::RateLimited => format!("provider rate limited the request ({location})"),
        _ => format!("provider returned {location}"),
    }
}

/// A failure that says only "no answer", which is `unavailable` for every adapter.
pub(crate) fn unavailable(message: impl Into<String>) -> Failure {
    Failure {
        status: Status::Unavailable,
        message: message.into(),
    }
}

/// A provider count whose unit the provider did not name.
pub(crate) fn unknown_unit(value: Option<f64>) -> Option<Amount> {
    value.map(|value| Amount {
        value,
        unit: Unit::Unknown,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        classify_status, failure_with_snippet, integer_value, known_status, lenient_bool,
        lenient_count, lenient_integer, lenient_number, lenient_seconds, lenient_text,
        number_value, redacted_snippet, refusal_message, status_location,
        timestamp_from_milliseconds, timestamp_from_seconds, truncate, whole_value,
    };
    use jiff::Timestamp;
    use quorgi_core::domain::Status;
    use quorgi_core::redact::Redactor;
    use serde::Deserialize;
    use serde_json::json;

    #[derive(Debug, Deserialize)]
    struct Sample {
        #[serde(default, deserialize_with = "lenient_number")]
        number: Option<f64>,
        #[serde(default, deserialize_with = "lenient_seconds")]
        seconds: Option<u64>,
        #[serde(default, deserialize_with = "lenient_integer")]
        integer: Option<i64>,
        #[serde(default, deserialize_with = "lenient_count")]
        count: Option<u32>,
        #[serde(default, deserialize_with = "lenient_text")]
        text: Option<String>,
        #[serde(default, deserialize_with = "lenient_bool")]
        flag: Option<bool>,
    }

    fn sample(json: serde_json::Value) -> Sample {
        serde_json::from_value(json).expect("the lenient readers never fail a body")
    }

    #[test]
    fn a_string_holding_a_number_is_that_number() {
        let value = sample(json!({"number": "42.5", "seconds": "90", "integer": "-7"}));

        assert_eq!(value.number, Some(42.5));
        assert_eq!(value.seconds, Some(90));
        assert_eq!(value.integer, Some(-7));
    }

    #[test]
    fn an_empty_or_blank_string_is_unknown() {
        let value = sample(json!({"number": "", "seconds": "   ", "integer": ""}));

        assert_eq!(value.number, None);
        assert_eq!(value.seconds, None);
        assert_eq!(value.integer, None);
    }

    #[test]
    fn a_non_finite_reading_is_never_a_value() {
        for text in ["NaN", "nan", "inf", "-inf", "Infinity"] {
            assert_eq!(
                number_value(&serde_json::Value::String(text.to_string())),
                None,
                "{text} is not a finite number"
            );
        }
        assert_eq!(
            whole_value(&serde_json::Value::String("1.5".to_string())),
            None
        );
    }

    #[test]
    fn an_integral_reader_rejects_a_fraction() {
        assert_eq!(whole_value(&json!(3.0)), Some(3.0));
        assert_eq!(whole_value(&json!(3.25)), None);
        assert_eq!(integer_value(&json!("3.25")), None);
    }

    #[test]
    fn a_value_too_large_for_its_target_is_unknown() {
        assert_eq!(number_value(&json!(1e308)), Some(1e308), "still finite");
        assert_eq!(
            sample(json!({"seconds": "1e30", "integer": "1e30"})).seconds,
            None
        );
        assert_eq!(
            sample(json!({"seconds": "1e30", "integer": "1e30"})).integer,
            None
        );
        assert_eq!(sample(json!({"count": "1e30"})).count, None);
    }

    #[test]
    fn a_text_or_boolean_reader_accepts_the_other_scalar_spellings() {
        let value = sample(json!({"text": 7, "flag": "TRUE"}));
        assert_eq!(value.text.as_deref(), Some("7"));
        assert_eq!(value.flag, Some(true));

        let value = sample(json!({"text": ["not", "text"], "flag": 0}));
        assert_eq!(value.text, None);
        assert_eq!(value.flag, Some(false));
    }

    #[test]
    fn seconds_and_milliseconds_agree_at_their_boundary() {
        let second = timestamp_from_seconds(1).expect("one second after the epoch");
        let millisecond = timestamp_from_milliseconds(1_000).expect("one thousand ms");

        assert_eq!(second, millisecond);
        assert_eq!(second.as_millisecond(), 1_000);
        assert_eq!(
            timestamp_from_seconds(0),
            Some(Timestamp::from_second(0).expect("the epoch"))
        );
        assert_eq!(
            timestamp_from_milliseconds(1)
                .expect("one ms")
                .as_millisecond(),
            1
        );
    }

    #[test]
    fn a_non_positive_millisecond_value_is_a_sentinel_not_an_instant() {
        assert_eq!(timestamp_from_milliseconds(0), None);
        assert_eq!(timestamp_from_milliseconds(-1), None);
    }

    #[test]
    fn truncation_counts_characters_and_marks_the_cut() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("exactly ten", 11), "exactly ten");

        let cut = truncate("abcdefghij", 5);
        assert_eq!(cut.chars().count(), 5);
        assert_eq!(cut, "abcd…");
    }

    #[test]
    fn a_snippet_is_redacted_before_it_is_cut() {
        let redactor = Redactor::new().with_secret("secret-token-value");
        let text = format!("secret-token-value {}", "x".repeat(500));

        let snippet = redacted_snippet(&text, &redactor, 40);

        assert!(!snippet.contains("secret-token-value"), "{snippet}");
        assert!(snippet.chars().count() <= 40, "{snippet}");
        assert!(snippet.contains("[redacted-token]"), "{snippet}");
    }

    #[test]
    fn a_failure_appends_only_a_non_blank_snippet_and_caps_the_result() {
        let redactor = Redactor::new();

        let blank = failure_with_snippet(
            Status::Unavailable,
            "provider returned HTTP 500".to_string(),
            "   ",
            &redactor,
            10,
            100,
        );
        assert_eq!(blank.message, "provider returned HTTP 500");

        let detailed = failure_with_snippet(
            Status::Unavailable,
            "provider returned HTTP 500".to_string(),
            &"x".repeat(100),
            &redactor,
            10,
            20,
        );
        assert!(detailed.message.chars().count() <= 20);
        assert!(detailed.message.ends_with('…'), "{}", detailed.message);
    }

    #[test]
    fn status_classification_keeps_403_distinct_only_when_asked() {
        assert_eq!(classify_status(401, false), Status::Unauthenticated);
        assert_eq!(classify_status(403, false), Status::Unavailable);
        assert_eq!(classify_status(403, true), Status::Unauthenticated);
        assert_eq!(classify_status(429, false), Status::RateLimited);
        assert_eq!(classify_status(500, true), Status::Unavailable);
        assert_eq!(known_status(500, true), None);
        assert_eq!(known_status(429, true), Some(Status::RateLimited));
    }

    #[test]
    fn a_refusal_names_what_was_refused_and_where_it_was_recorded() {
        assert_eq!(
            refusal_message(
                Status::Unauthenticated,
                "the access token",
                &status_location(401, None)
            ),
            "provider rejected the access token (HTTP 401)"
        );
        assert_eq!(
            refusal_message(
                Status::RateLimited,
                "the API key",
                &status_location(429, Some(429))
            ),
            "provider rate limited the request (HTTP 429)",
            "a body code repeating the status adds nothing"
        );
        assert_eq!(
            refusal_message(
                Status::Unavailable,
                "the API key",
                &status_location(200, Some(1001))
            ),
            "provider returned HTTP 200, body code 1001"
        );
    }
}
