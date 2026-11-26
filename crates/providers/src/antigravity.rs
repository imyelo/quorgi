//! The Antigravity adapter: the two AI Code calls the `agy` CLI makes for its own panel.
//!
//! Antigravity — Google's agent suite, and the CLI this machine runs as `agy` — sells a
//! consumer plan whose quota lives in the AI Code service behind
//! `aicode.googleapis.com`. The CLI exposes the numbers as `/usage`; the panel behind
//! that command is built from `fetchQuotaStatus`, and the plan label from
//! `fetchLicenses`. Both are plain JSON GETs with the OAuth token the CLI already holds.
//!
//! # The credential
//!
//! `agy` keeps its OAuth token in the OS keychain as `gemini/antigravity`, written
//! through the Go keyring library, which wraps the JSON as
//! `go-keyring-base64:<base64>`. The decoded object is
//! `{ "token": { "access_token", "refresh_token", "expiry", "expires_in" },
//! "auth_method": "consumer", "id_token_email": … }`. Core unwraps that envelope and
//! reads `token.access_token` and `token.expiry`; quorgi reads the entry and never
//! writes it (ADR-0001). The CLI refreshes the token in place, so a stale read is the
//! same `auth!` every other read-only credential gets.
//!
//! # The wire
//!
//! ```text
//! GET https://aicode.googleapis.com/v1alpha:fetchQuotaStatus
//! Authorization: Bearer <token>
//!
//! GET https://aicode.googleapis.com/v1alpha:fetchLicenses
//! Authorization: Bearer <token>
//! ```
//!
//! The second call names the plan: `licenses[].tierDisplayName`, observed as
//! `Google AI Pro`. It is tolerated as absent — losing a label must never cost the
//! numbers.
//!
//! `fetchQuotaStatus` answers a per-model list and a `quotaSummary`. The summary is the
//! one the CLI panel draws: groups, each with a display name and two buckets, one
//! `weekly` and one `5h`.
//!
//! ```json
//! {
//!   "quotaSummary": {
//!     "groups": [
//!       { "displayName": "Gemini Models",
//!         "buckets": [
//!           { "bucketId": "gemini-weekly", "displayName": "Weekly Limit Remaining",
//!             "refreshWindowLabel": "weekly", "remainingFraction": 0.9899833,
//!             "resetTime": "2026-12-02T20:26:27Z" },
//!           { "bucketId": "gemini-5h", … }
//!         ] },
//!       { "displayName": "Claude and GPT models",
//!         "buckets": [
//!           { "bucketId": "3p-weekly", "refreshWindowLabel": "weekly",
//!             "remainingFraction": 1 },           // no resetTime
//!           { "bucketId": "3p-5h", … }
//!         ] }
//!     ]
//!   }
//! }
//! ```
//!
//! # What becomes a window
//!
//! One window per summary bucket, keyed by its `bucketId`. `remainingFraction` is the
//! only quantity the provider states, so a window carries percentages and nothing else:
//! percentages are derived, and no used/limit pair is invented from a fraction.
//!
//! The body is proto3 JSON, so a zero `remainingFraction` is absent rather than `0.0`.
//! An absent fraction is read as zero: that is the exhausted limit the CLI's `/usage`
//! draws as `0%`, and it must keep its window. Only a bucket with no `bucketId` is
//! dropped, because naming it would mean deriving an id from a display sentence.
//!
//! The ledger names a window for a person, and the two groups share the bucket names
//! `Weekly Limit Remaining` and `Five Hour Limit Remaining`. The provider's own
//! `bucketId` already separates the families as `gemini-*` and `3p-*`, so the name is
//! `Gemini · 7d` / `3P · 5h`: the id's prefix, then the span. `3P` is the provider's
//! word for its third-party models (Claude and GPT-OSS), kept rather than expanded to
//! a label the data does not state. The span comes from `refreshWindowLabel`
//! (`weekly` is seven days, `5h` is five hours) through the shared duration name; a
//! label this build does not know keeps its own text rather than a guessed length.
//!
//! The third-party buckets state no `resetTime`, so their windows have no reset. Absent
//! stays absent: the weekly clock of the Gemini group is not copied onto them.
//!
//! The per-model `buckets` list at the top of the body repeats the same fractions for
//! the same moment, one row per model. It is not drawn as windows — six rows for two
//! limits would say less than the summary's two.
//!
//! No window is marked primary: both groups have a five-hour and a weekly window, and
//! the coordinator promotes the shortest (C30).
//!
//! # Failures
//!
//! 401 is `unauthenticated`; 429 is `rate_limited`; 403 is left ungrouped, because this
//! provider answers it both for a refused token and for an account without the plan's
//! entitlement. Everything else — 5xx, a transport error, a malformed body, a body with
//! no `quotaSummary` — is `unavailable`.
//!
//! # Confidence in the shape
//!
//! `tests/fixtures/recorded/antigravity-2026-11-25/` holds both bodies captured from
//! this machine on 2026-11-25, on a Google AI Pro account. The endpoint is the one the
//! vendor's own client calls, not a published API; the conditions of ADR-0013 hold —
//! it answers JSON, a stored read-only credential opens it, and failure is stated.

use std::collections::HashSet;

use serde::Deserialize;

use quorgi_core::domain::{Account, Failure, Observation, Window, WindowKind};
use quorgi_core::normalise::{dedupe_id, duration_id, window_name};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::common::{
    MAX_ERROR_CHARS, base_url_or, classify_status, describe_http_error, endpoint_url,
    failure_with_snippet, lenient_number, lenient_text, parse_timestamp, refusal_message,
    status_location, unavailable,
};
use crate::http::{HttpRequest, USER_AGENT};

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "antigravity";

/// Where the AI Code service lives.
pub const DEFAULT_BASE_URL: &str = "https://aicode.googleapis.com";

/// The call that returns the plan's quota summary.
const QUOTA_PATH: &str = "/v1alpha:fetchQuotaStatus";

/// The second call, which names the plan.
const LICENSES_PATH: &str = "/v1alpha:fetchLicenses";

/// One refresh per five minutes at most: both windows move with use, not with the clock.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 300;

/// Data older than thirty minutes is reported as stale.
pub const DEFAULT_TTL_SECS: u64 = 1_800;

/// The `options` keys this adapter reads.
pub const OPTIONS: &[&str] = &["base_url"];

/// The endpoint paths this adapter asks at, on any configured host.
pub const ENDPOINT_PATHS: &[&str] = &[QUOTA_PATH, LICENSES_PATH];

/// One refusal's quoted body.
const SNIPPET_CHARS: usize = 120;

/// What a refusal blames.
const SUBJECT: &str = "the Antigravity credential";

/// The five-hour bucket's span, in seconds.
const FIVE_HOURS_SECS: u64 = 18_000;

/// The weekly bucket's span, in seconds.
const WEEK_SECS: u64 = 604_800;

/// Fetches and normalises one account: the windows and the plan, or the failure that
/// explains why neither arrived.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    let Some(token) = ctx.credential.access_token.as_deref() else {
        return Err(Failure::misconfigured(
            "the antigravity provider needs a credential, and this account declares none",
        ));
    };

    let redactor = Redactor::new().with_secret(token.to_owned());
    let base = base_url_or(account, DEFAULT_BASE_URL);

    let request = HttpRequest::get(endpoint_url(&base, QUOTA_PATH))
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT);

    let response = match ctx.http.execute(&request) {
        Ok(response) => response,
        Err(error) => {
            return Err(unavailable(describe_http_error(
                &error,
                &redactor,
                MAX_ERROR_CHARS,
            )));
        }
    };

    if !(200..300).contains(&response.status) {
        return Err(provider_failure(response.status, &response.body, &redactor));
    }

    let parsed: QuotaResponse = match serde_json::from_slice(&response.body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return Err(unavailable(format!(
                "provider returned HTTP {} with malformed JSON",
                response.status
            )));
        }
    };

    let Some(summary) = parsed.quota_summary else {
        return Err(unavailable(format!(
            "provider returned HTTP {} without a quota summary",
            response.status
        )));
    };

    Ok(Observation {
        // A second call, tolerated as absent: the label decorates the numbers.
        plan: plan_name(&base, token, ctx),
        windows: windows_of(&summary),
        // The account holds a subscription, not money.
        balances: Vec::new(),
        // A plan with limits is not an account without one.
        unlimited: false,
        reset_cards: None,
        // The body states reset moments, not when they were observed.
        source_time: None,
    })
}

/// Every bucket the summary reports, as one window per bucket.
fn windows_of(summary: &QuotaSummary) -> Vec<Window> {
    let mut used_ids = HashSet::new();
    let mut windows = Vec::new();

    for group in &summary.groups {
        for bucket in &group.buckets {
            if let Some(window) = window_of(bucket, &mut used_ids) {
                windows.push(window);
            }
        }
    }

    windows
}

/// One bucket as one window, or `None` when it states no identifier.
///
/// A bucket without a `bucketId` would need an id derived from a display sentence, so
/// it does not become a guess.
///
/// An absent `remainingFraction` is **zero**, not unknown: the body is proto3 JSON, which
/// omits a field at its default value, and the CLI's own `/usage` draws such a bucket as
/// `0%` (observed on an exhausted `3p-5h` on 2026-11-26). Dropping the window would hide
/// the one number a person most needs — the limit they have run out of.
fn window_of(bucket: &Bucket, used_ids: &mut HashSet<String>) -> Option<Window> {
    let key = bucket
        .bucket_id
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())?;

    let fraction = bucket.remaining_fraction.unwrap_or(0.0);
    if !fraction.is_finite() {
        return None;
    }
    let remaining_percent = (fraction * 100.0).clamp(0.0, 100.0);
    let used_percent = (100.0 - remaining_percent).clamp(0.0, 100.0);

    let duration_secs = bucket.refresh_window_label.as_deref().and_then(duration_of);
    let span = bucket
        .refresh_window_label
        .as_deref()
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .map(|label| duration_secs.map_or_else(|| label.to_string(), duration_id))
        .or_else(|| bucket.display_name.clone())
        .unwrap_or_else(|| key.to_string());

    let name = match group_token(key) {
        Some(group) => format!("{group} · {span}"),
        None => span,
    };

    Some(Window {
        id: dedupe_id(key.to_string(), used_ids),
        name: window_name(Some(&name), key),
        // Both groups carry the same two spans, so no one window represents the
        // account; the coordinator promotes the shortest (C30).
        primary: false,
        kind: WindowKind::Recurring,
        duration_secs,
        anchor: None,
        starts_at: None,
        resets_at: bucket.reset_time.as_deref().and_then(parse_timestamp),
        expires_at: None,
        // The provider states a fraction, not a used/limit pair.
        used: None,
        limit: None,
        remaining: None,
        used_percent: Some(used_percent),
        remaining_percent: Some(remaining_percent),
    })
}

/// The family a bucket belongs to, read from the provider's own id prefix.
///
/// `gemini-weekly` becomes `Gemini` and `3p-weekly` becomes `3P`. An id with no
/// separator names no family, and the window keeps the span alone.
fn group_token(key: &str) -> Option<String> {
    let prefix = key.split_once('-')?.0.trim();
    if prefix.is_empty() {
        return None;
    }

    let mut characters = prefix.chars();
    let first = characters.next()?;
    let mut token = String::new();
    if first.is_ascii_digit() {
        token.push_str(&prefix.to_ascii_uppercase());
    } else {
        token.extend(first.to_uppercase());
        token.push_str(characters.as_str());
    }

    Some(token)
}

/// The span a provider label names, when this build knows it.
///
/// The two labels the panel uses are `weekly` and `5h`; anything else states no length
/// rather than a guessed one.
fn duration_of(label: &str) -> Option<u64> {
    match label.trim().to_ascii_lowercase().as_str() {
        "weekly" | "week" => Some(WEEK_SECS),
        "5h" | "five-hour" | "five hour" => Some(FIVE_HOURS_SECS),
        _ => None,
    }
}

/// The plan the account is on, or `None` when the second call did not answer.
///
/// Every failure here is silent by design: the label decorates the numbers, and a
/// decoration that did not arrive must not replace them with a failure.
fn plan_name(base: &str, token: &str, ctx: &FetchContext<'_>) -> Option<String> {
    let request = HttpRequest::get(endpoint_url(base, LICENSES_PATH))
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT);

    let response = ctx.http.execute(&request).ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }

    let parsed: LicensesResponse = serde_json::from_slice(&response.body).ok()?;
    parsed
        .licenses
        .into_iter()
        .find_map(|license| license.tier_display_name)
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

/// What a non-2xx answer means, and the short redacted snippet that explains it.
fn provider_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    // 403 is left ungrouped: the provider uses it both for a refused token and for an
    // account the service says has no license.
    let kind = classify_status(status, false);
    let message = refusal_message(kind, SUBJECT, &status_location(status, None));

    let detail = serde_json::from_slice::<ErrorEnvelope>(body)
        .ok()
        .and_then(|envelope| envelope.error)
        .and_then(|error| error.message)
        .map(|message| message.trim().to_string())
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| String::from_utf8_lossy(body).into_owned());

    failure_with_snippet(
        kind,
        message,
        &detail,
        redactor,
        SNIPPET_CHARS,
        MAX_ERROR_CHARS,
    )
}

/// The quota answer. Only the summary is drawn; the per-model list repeats it.
#[derive(Debug, Default, Deserialize)]
struct QuotaResponse {
    #[serde(default, rename = "quotaSummary")]
    quota_summary: Option<QuotaSummary>,
}

/// The panel the CLI's `/usage` draws: one entry per model family, two spans each.
#[derive(Debug, Default, Deserialize)]
struct QuotaSummary {
    #[serde(default)]
    groups: Vec<Group>,
}

#[derive(Debug, Default, Deserialize)]
struct Group {
    #[serde(default)]
    buckets: Vec<Bucket>,
}

/// One limit as the provider states it.
#[derive(Debug, Default, Deserialize)]
struct Bucket {
    #[serde(default, rename = "bucketId", deserialize_with = "lenient_text")]
    bucket_id: Option<String>,
    #[serde(default, rename = "displayName", deserialize_with = "lenient_text")]
    display_name: Option<String>,
    #[serde(
        default,
        rename = "refreshWindowLabel",
        deserialize_with = "lenient_text"
    )]
    refresh_window_label: Option<String>,
    #[serde(
        default,
        rename = "remainingFraction",
        deserialize_with = "lenient_number"
    )]
    remaining_fraction: Option<f64>,
    #[serde(default, rename = "resetTime", deserialize_with = "lenient_text")]
    reset_time: Option<String>,
}

/// The license answer. Only the tier's display name is read.
#[derive(Debug, Default, Deserialize)]
struct LicensesResponse {
    #[serde(default)]
    licenses: Vec<License>,
}

#[derive(Debug, Default, Deserialize)]
struct License {
    #[serde(default, rename = "tierDisplayName", deserialize_with = "lenient_text")]
    tier_display_name: Option<String>,
}

/// The service's refusal envelope: `{"error":{"message":"…"}}`.
#[derive(Debug, Default, Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    error: Option<ErrorBody>,
}

#[derive(Debug, Default, Deserialize)]
struct ErrorBody {
    #[serde(default, deserialize_with = "lenient_text")]
    message: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{duration_of, group_token};

    #[test]
    fn the_group_token_comes_from_the_providers_own_prefix() {
        assert_eq!(group_token("gemini-weekly").as_deref(), Some("Gemini"));
        assert_eq!(group_token("3p-weekly").as_deref(), Some("3P"));
        assert_eq!(group_token("weekly"), None, "no separator, no family");
        assert_eq!(group_token("-weekly"), None, "an empty prefix names none");
    }

    #[test]
    fn only_the_stated_spans_become_seconds() {
        assert_eq!(duration_of("weekly"), Some(604_800));
        assert_eq!(duration_of("5h"), Some(18_000));
        assert_eq!(duration_of("monthly"), None);
    }
}
