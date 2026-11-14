//! The OpenCode Go adapter: one GET, three provider-named windows.
//!
//! OpenCode Go is a subscription with three limits — a rolling window, a weekly
//! window and a month window — reported by `/v1/usage` on `opencode.ai/zen/go`.
//! A live capture (2026-11-14, `tests/fixtures/recorded/opencode-go-2026-11-14/`)
//! answers `usage.{rolling,weekly,monthly}`, each `{status, percent, resetsAt}`.
//! Each window carries a used percentage and the moment it resets; that is all the
//! body says. There is no balance, no plan name and no reset-card list on this
//! endpoint, so this adapter invents none of them: an absent field stays absent
//! rather than becoming a zero or a guess.
//!
//! Authorisation is a bearer token: the `access` value of the opencode credential row
//! travels as `Authorization: Bearer …`. The same request with `x-opencode-session`
//! answered 401, so that header is not sent. A settled client `User-Agent` goes with
//! it, though the capture does not prove the endpoint demands one. The token is
//! resolved here, before a request is built: a credential without one is
//! `misconfigured` and nothing is sent. Nothing refreshes the token — when it expires
//! the owner re-authenticates (ADR-0001).
//!
//! One [`fetch`] call is one refresh and one request.
//!
//! # Windows, primary, identifiers
//!
//! The three windows are read by the provider's own keys — `rolling`, `weekly` and
//! `monthly` (with `month` accepted as the provider's other spelling) — and the key
//! is reused as the window id. A duration is stored only when the body states one,
//! which this body does not: `rolling` is not translated into five hours, because a
//! name is not a measurement.
//!
//! No primary marker is known to exist on this endpoint, and the capture marks
//! nothing. So no window is promoted on quorgi's authority: when the provider marks
//! one it is honoured, otherwise the coordinator chooses among the windows present
//! (C30).
//!
//! The per-window `status` string — `ok` — is not part of the model. The percentage
//! already carries the same information, and a label is never converted into a number
//! to make it fit a field.
//!
//! # Evidence status
//!
//! Confirmed by the capture: the endpoint, the bearer scheme, the `usage` wrapper,
//! the three keys, `percent` as the used percentage (remaining is the other side of
//! 100), `resetsAt` as an RFC 3339 string with `Z` and milliseconds, the absence of a
//! duration field, and the unified failure mapping. The body holds no identifier, so
//! the recorded bytes needed no scrubbing.
//!
//! Not confirmed: whether the endpoint rejects an anonymous client, and whether it
//! ever sends a primary mark or a `month` spelling. Both are read leniently.
//!
//! Numeric fields are read leniently (PRD C26): a number may arrive as a JSON string,
//! and one unreadable value becomes unknown rather than failing the whole body.

use std::collections::HashSet;

use serde::Deserialize;
use serde_json::{Map, Value};

use quorgi_core::domain::{Account, Failure, Observation, Status, Window};
use quorgi_core::normalise::{dedupe_id, percentages, window_id, window_kind, window_name};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::common::{
    MAX_ERROR_CHARS, base_url_or, classify_status, describe_http_error, endpoint_url,
    failure_with_snippet, lenient_number, lenient_seconds, parse_timestamp, refusal_message,
    status_location,
};
use crate::http::{HttpRequest, USER_AGENT};

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "opencode-go";

/// Where the account endpoint lives when an account does not override it.
pub const DEFAULT_BASE_URL: &str = "https://opencode.ai/zen/go";

/// One refresh per minute at most.
///
/// The reported percentages are whole numbers over a monthly allowance, so the
/// smallest observable step is one percent of a month's quota — a minute is already
/// finer than the data, and a tab bar redrawing cannot turn that into a request storm.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 60;
/// Data older than five minutes is reported as stale.
///
/// The shortest window is the rolling one, hours long, so five minutes is a small
/// fraction of it while still keeping a manually refreshed answer current.
pub const DEFAULT_TTL_SECS: u64 = 300;

const USAGE_PATH: &str = "/v1/usage";

/// The `options` keys this adapter reads.
pub const OPTIONS: &[&str] = &["base_url"];

/// The endpoint path this adapter asks at.
///
/// A base URL that already ends with it is joined to the same address. A base ending in
/// `/v1` is not listed: the adapter strips that segment before appending, so the
/// `/v1/usage` a configured root already implies is not repeated.
pub const ENDPOINT_PATHS: &[&str] = &[USAGE_PATH];
/// The scheme the endpoint accepts. The console-session header it once seemed to want
/// answers 401, so it is never sent.
const AUTH_SCHEME: &str = "Bearer";

/// The three windows, in the order they are reported, with every spelling accepted
/// for each. The first spelling is the provider's own.
const WINDOW_KEYS: &[&[&str]] = &[&["rolling"], &["weekly"], &["monthly", "month"]];

/// Fetches and normalises one account: provider data, or the failure that explains it.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    // The token is the credential's access value: quorgi's secret holds the `access`
    // string from the opencode credential row. Which source it came from —
    // environment, secret store or file — is core's business, not this adapter's.
    let Some(token) = ctx
        .credential
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
    else {
        return Err(Failure::misconfigured(
            "the opencode-go provider needs an access token in its credential (sent as Authorization: Bearer), and this account has none",
        ));
    };

    let redactor = Redactor::new().with_secret(token.to_owned());
    let response = match ctx.http.execute(&bearer_get(
        &usage_url(&base_url_or(account, DEFAULT_BASE_URL)),
        token,
    )) {
        Ok(response) => response,
        Err(error) => {
            return Err(Failure {
                status: Status::Unavailable,
                message: describe_http_error(&error, &redactor, MAX_ERROR_CHARS),
            });
        }
    };

    if !(200..300).contains(&response.status) {
        return Err(provider_failure(response.status, &response.body, &redactor));
    }

    let usage: UsageResponse = match serde_json::from_slice(&response.body) {
        Ok(usage) => usage,
        Err(_) => {
            return Err(Failure {
                status: Status::Unavailable,
                message: format!(
                    "provider returned HTTP {} with malformed JSON",
                    response.status
                ),
            });
        }
    };

    Ok(normalise(usage))
}

/// The token-bearing GET: a bearer credential, and quorgi's own user agent — the
/// endpoint rejects an anonymous client.
fn bearer_get(url: &str, token: &str) -> HttpRequest {
    HttpRequest::get(url)
        .header("Authorization", format!("{AUTH_SCHEME} {token}"))
        .header("User-Agent", USER_AGENT)
}

/// The usage path for one base URL.
///
/// A configured base often already names the API root (`.../zen/go/v1`), so a trailing
/// `/v1` is dropped before the join and not repeated. Any other prefix is kept as
/// given, because a gateway may serve the endpoint under its own path.
fn usage_url(base: &str) -> String {
    let root = base.trim_end_matches('/');
    endpoint_url(root.strip_suffix("/v1").unwrap_or(root), USAGE_PATH)
}

/// The usage body: the windows either wrapped in `usage` or at the top level.
///
/// The capture wraps them in `usage`; the bare shape is still accepted because the
/// wrapper costs nothing to tolerate. Everything else is kept aside rather than
/// interpreted. Unknown fields — a plan name, a server timestamp — do not become data
/// here; they are not part of the contract this adapter has evidence for.
#[derive(Debug, Default, Deserialize)]
struct UsageResponse {
    /// Some deployments wrap the windows in an object; it may be absent.
    #[serde(default)]
    usage: Option<Value>,
    /// The provider's own name for the primary window, in either spelling.
    #[serde(default)]
    primary: Option<Value>,
    #[serde(default, alias = "primaryWindow")]
    primary_window: Option<Value>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl UsageResponse {
    /// The object holding the window keys: the wrapper when it is an object, else the
    /// body itself.
    fn container(&self) -> &Map<String, Value> {
        self.usage
            .as_ref()
            .and_then(Value::as_object)
            .unwrap_or(&self.rest)
    }
}

/// One window as the provider sends it: a used percentage and a reset moment.
#[derive(Debug, Default, Deserialize)]
struct WindowPayload {
    /// The provider's key, when it repeats it inside the window.
    key: Option<String>,
    name: Option<String>,
    #[serde(
        default,
        alias = "used_percent",
        alias = "usedPercent",
        deserialize_with = "lenient_number"
    )]
    percent: Option<f64>,
    #[serde(
        default,
        alias = "durationSeconds",
        deserialize_with = "lenient_seconds"
    )]
    duration_secs: Option<u64>,
    #[serde(default, alias = "resetsAt")]
    resets_at: Option<Value>,
    /// The provider's own primary marker, when the mark travels with the window.
    #[serde(default)]
    primary: Option<Value>,
}

fn normalise(response: UsageResponse) -> Observation {
    let marked = primary_mark(&response);
    let mut used_ids = HashSet::new();
    let mut primary_taken = false;
    let mut windows = Vec::new();

    for spellings in WINDOW_KEYS {
        let Some((container_key, value)) = spellings
            .iter()
            .find_map(|key| response.container().get(*key).map(|value| (*key, value)))
        else {
            // A window the provider does not report is absent, not empty. The rest of
            // the body still counts: a missing month must not cost the other two.
            continue;
        };

        // A window that is not an object (`null`, a string) is skipped by itself.
        let Ok(payload) = serde_json::from_value::<WindowPayload>(value.clone()) else {
            continue;
        };

        let primary = !primary_taken && marks_primary(&payload, container_key, marked.as_deref());
        primary_taken |= primary;
        windows.push(build_window(
            container_key,
            &payload,
            primary,
            &mut used_ids,
        ));
    }

    Observation {
        // The endpoint is not known to report these, so nothing is invented for them.
        plan: None,
        windows,
        balances: Vec::new(),
        unlimited: false,
        reset_cards: None,
        source_time: None,
    }
}

/// The provider's primary mark, lowercased, from either top-level spelling.
fn primary_mark(response: &UsageResponse) -> Option<String> {
    [response.primary.as_ref(), response.primary_window.as_ref()]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|mark| !mark.is_empty())
        .map(str::to_ascii_lowercase)
}

/// Whether this window is the one the provider designates.
///
/// No mark was seen in the capture, so this only answers a body that one day carries
/// one: a flag on the window itself, or a top-level name matching the window's key or
/// display name.
fn marks_primary(payload: &WindowPayload, container_key: &str, marked: Option<&str>) -> bool {
    if payload
        .primary
        .as_ref()
        .is_some_and(|value| value == &Value::Bool(true))
    {
        return true;
    }

    let Some(marked) = marked else {
        return false;
    };
    [
        Some(container_key),
        payload.key.as_deref(),
        payload.name.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|candidate| candidate.trim().to_ascii_lowercase() == marked)
}

fn build_window(
    container_key: &str,
    payload: &WindowPayload,
    primary: bool,
    used_ids: &mut HashSet<String>,
) -> Window {
    let base_id = window_key_id(payload, container_key);
    let name = window_name(payload.name.as_deref(), &base_id);
    let id = dedupe_id(base_id, used_ids);

    // The provider's percentage wins and is clamped; the remaining side is the same
    // percentage read from the other end.
    let (used_percent, remaining_percent) = percentages(payload.percent, None, None);
    let resets_at = payload
        .resets_at
        .as_ref()
        .and_then(Value::as_str)
        .and_then(parse_timestamp);

    Window {
        id,
        name,
        primary,
        kind: window_kind(None, None),
        duration_secs: payload.duration_secs,
        anchor: None,
        starts_at: None,
        resets_at,
        expires_at: None,
        // A percentage is not a count: the adapter does not multiply it into a quota
        // the provider never stated.
        used: None,
        limit: None,
        remaining: None,
        used_percent,
        remaining_percent,
    }
}

/// The window id: the provider's own key, else a duration, else the name.
///
/// The provider keys every window, so the duration branch only answers a body that
/// names a span instead of a window; it is kept because the rule is the model's.
fn window_key_id(payload: &WindowPayload, container_key: &str) -> String {
    let key = payload
        .key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .or_else(|| Some(container_key.trim()).filter(|key| !key.is_empty()));

    window_id(key, payload.duration_secs, payload.name.as_deref())
}

/// What a non-2xx answer means, and the short redacted snippet that explains it.
///
/// The mapping is the project-wide one: a 401 is the credential's fault, a 429 is the
/// provider asking us to slow down, and everything else — a 403 for a lapsed
/// subscription included — is the provider being unavailable. `Retry-After` is
/// deliberately not read: retry timing belongs to the coordination layer.
fn provider_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let text = String::from_utf8_lossy(body);
    let kind = classify_status(status, false);
    let message = refusal_message(kind, "the access token", &status_location(status, None));

    failure_with_snippet(
        kind,
        message,
        &text,
        redactor,
        MAX_ERROR_CHARS,
        MAX_ERROR_CHARS,
    )
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_TTL_SECS, ID, WindowPayload, usage_url, window_key_id};
    use crate::limits;

    #[test]
    fn the_adapter_defaults_apply_when_nothing_is_configured() {
        let defaults = limits(ID, None).expect("opencode-go is registered");

        assert_eq!(defaults.min_interval_secs, 60);
        assert_eq!(defaults.ttl_secs, 300);
        assert_eq!(defaults.ttl_secs, DEFAULT_TTL_SECS);
    }

    #[test]
    fn the_default_endpoint_is_the_account_usage_path() {
        assert_eq!(
            usage_url("https://opencode.ai/zen/go"),
            "https://opencode.ai/zen/go/v1/usage"
        );
    }

    #[test]
    fn an_api_root_that_already_names_v1_is_not_repeated() {
        assert_eq!(
            usage_url("https://opencode.ai/zen/go/v1"),
            "https://opencode.ai/zen/go/v1/usage"
        );
        assert_eq!(
            usage_url("https://opencode.ai/zen/go/v1/"),
            "https://opencode.ai/zen/go/v1/usage"
        );
        assert_eq!(
            usage_url("https://gateway.example.com/opencode"),
            "https://gateway.example.com/opencode/v1/usage"
        );
        assert_eq!(
            usage_url("https://opencode.ai/zen/go/v1/usage"),
            "https://opencode.ai/zen/go/v1/usage"
        );
    }

    #[test]
    fn an_id_falls_back_to_the_duration_when_no_key_exists() {
        let payload = WindowPayload {
            duration_secs: Some(18_000),
            ..WindowPayload::default()
        };

        assert_eq!(window_key_id(&payload, ""), "5h", "no key at all");
        assert_eq!(
            window_key_id(&payload, "rolling"),
            "rolling",
            "the provider's key wins over its duration"
        );

        let repeated_key = WindowPayload {
            key: Some("weekly".to_string()),
            ..WindowPayload::default()
        };
        assert_eq!(window_key_id(&repeated_key, "monthly"), "weekly");
    }
}
