//! The OpenCode Go adapter: one GET, three provider-named windows.
//!
//! OpenCode Go is a subscription with three limits — a rolling window, a weekly
//! window and a month window — reported by `/v1/usage` on `opencode.ai/zen/go`.
//! Each window carries a used percentage and the moment it resets; that is all the
//! body is known to say. There is no balance, no plan name and no reset-card list on
//! this endpoint, so this adapter invents none of them: an absent field stays absent
//! rather than becoming a zero or a guess.
//!
//! Authorisation is not a bearer token. The console session travels in
//! `x-opencode-session`, and the endpoint also rejects requests that look like a
//! generic HTTP client, so a settled client `User-Agent` goes with it. Both are
//! resolved here, before a request is built: a credential without a session is
//! `misconfigured` and nothing is sent.
//!
//! One [`fetch`] call is one refresh and one request.
//!
//! # Windows, primary, identifiers
//!
//! The three windows are read by the provider's own keys — `rolling`, `weekly` and
//! `monthly` (with `month` accepted as the provider's other spelling) — and the key
//! is reused as the window id. A duration is stored only when the body states one;
//! `rolling` is not translated into five hours, because a name is not a measurement.
//!
//! `primary` is the window the provider marks. A response that marks no window
//! reports no primary: "the rolling window" is not promoted on quorgi's authority.
//!
//! A per-window `status` string — `ok`, `rate-limited` — is not part of the model. The
//! percentage already carries the same information, and a label is never converted
//! into a number to make it fit a field.
//!
//! # Evidence status
//!
//! No live capture exists yet — this endpoint has not been called with authorisation.
//! The mapping above is built from public documentation and other clients' handling of
//! the same endpoint. Confident: the endpoint, the session header, the three window
//! keys being percentages of one monthly allowance, and the unified failure mapping.
//! Inferred, and therefore parsed leniently: the envelope (`usage` wrapper or the bare
//! object), the spelling of `resetsAt`, where the primary mark lives, and whether the
//! body reports durations at all. Fixtures are synthetic and say so; the live smoke
//! step in the ticket is where these are confirmed or corrected.
//!
//! Numeric fields are read leniently (PRD C26): a number may arrive as a JSON string,
//! and one unreadable value becomes unknown rather than failing the whole body.

use std::collections::HashSet;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value};
use toml_edit::Item;

use quorgi_core::config::ProviderConfig;
use quorgi_core::coordinator::RefreshPolicy;
use quorgi_core::domain::{Account, Failure, Observation, Status, Window};
use quorgi_core::normalise::{dedupe_id, percentages, window_id, window_kind, window_name};
use quorgi_core::redact::Redactor;

use crate::http::{HttpError, HttpRequest};

pub use crate::FetchContext;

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
/// The header the console session is sent in. Not a bearer token.
const SESSION_HEADER: &str = "x-opencode-session";
const USER_AGENT: &str = concat!("quorgi/", env!("CARGO_PKG_VERSION"));
const MAX_ERROR_CHARS: usize = 200;

/// The three windows, in the order they are reported, with every spelling accepted
/// for each. The first spelling is the provider's own.
const WINDOW_KEYS: &[&[&str]] = &[&["rolling"], &["weekly"], &["monthly", "month"]];

/// Fetches and normalises one account: provider data, or the failure that explains it.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    // The session is the credential's token: which source it came from — environment,
    // secret store or file — is core's business, not this adapter's.
    let Some(session) = ctx
        .credential
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|session| !session.is_empty())
    else {
        return Err(Failure::misconfigured(format!(
            "the opencode-go provider needs a console session in its credential (sent as {SESSION_HEADER}), and this account has none"
        )));
    };

    // The `User-Agent` is compiled in, so this cannot fail in a shipped build; the
    // check exists because the endpoint rejects anonymous clients, and a blank agent
    // must stop the request rather than travel with it.
    let Some(user_agent) = client_user_agent() else {
        return Err(Failure::misconfigured(
            "the opencode-go provider needs a client User-Agent, and this build has none",
        ));
    };

    let redactor = Redactor::new().with_secret(session.to_owned());
    let response = match ctx.http.execute(&signed_get(
        &usage_url(&base_url(account)),
        session,
        user_agent,
    )) {
        Ok(response) => response,
        Err(error) => {
            return Err(Failure {
                status: Status::Unavailable,
                message: describe_http_error(&error, &redactor),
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

/// The coordination limits for an OpenCode Go account: adapter defaults, minus any
/// `[providers.opencode-go]` override.
pub fn limits(overrides: Option<&ProviderConfig>) -> RefreshPolicy {
    crate::policy(DEFAULT_MIN_INTERVAL_SECS, DEFAULT_TTL_SECS, overrides)
}

/// The session-bearing GET: no `Authorization`, and never an anonymous client.
fn signed_get(url: &str, session: &str, user_agent: &str) -> HttpRequest {
    HttpRequest::get(url)
        .header(SESSION_HEADER, session)
        .header("User-Agent", user_agent)
}

/// The User-Agent this build sends, unless it is blank.
fn client_user_agent() -> Option<&'static str> {
    let agent = USER_AGENT.trim();
    (!agent.is_empty()).then_some(agent)
}

/// The base URL an account asks for, or the account host.
fn base_url(account: &Account) -> String {
    account
        .options
        .get("base_url")
        .and_then(Item::as_str)
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .unwrap_or(DEFAULT_BASE_URL)
        .trim_end_matches('/')
        .to_string()
}

/// The usage path for one base URL.
///
/// A configured base often already names the API root (`.../zen/go/v1`), so a trailing
/// `/v1` is not repeated. Any other prefix is kept as given, because a gateway may
/// serve the endpoint under its own path.
fn usage_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    let base = base.strip_suffix("/v1").unwrap_or(base);
    format!("{base}{USAGE_PATH}")
}

/// The parsed numeric value of a JSON scalar, or `None` when it is not a number.
fn number_value(value: &Value) -> Option<f64> {
    let parsed = match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    parsed.is_finite().then_some(parsed)
}

fn lenient_number<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(number_value))
}

/// An integral value from the same lenient reading. A fractional or out-of-range
/// number is unknown: seconds are not rounded into something else.
fn whole_value(value: &Value) -> Option<f64> {
    number_value(value).filter(|number| number.fract() == 0.0)
}

fn lenient_seconds<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(whole_value)
        .and_then(|number| (number >= 0.0 && number <= u64::MAX as f64).then_some(number as u64)))
}

/// The usage body: the windows either wrapped in `usage` or at the top level.
///
/// Everything else is kept aside rather than interpreted. Unknown fields — a plan
/// name, a server timestamp — do not become data here; they are not part of the
/// contract this adapter has evidence for.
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
/// Two marks are accepted because the body is not yet captured: a flag on the window
/// itself, or a top-level name matching the window's key or display name.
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

fn parse_timestamp(text: &str) -> Option<Timestamp> {
    text.parse().ok()
}

fn describe_http_error(error: &HttpError, redactor: &Redactor) -> String {
    match error {
        HttpError::Timeout => "request timed out".to_string(),
        HttpError::Transport(detail) => truncate(
            &redactor.redact(&format!("network error: {detail}")),
            MAX_ERROR_CHARS,
        ),
    }
}

/// What a non-2xx answer means, and the short redacted snippet that explains it.
///
/// The mapping is the project-wide one: a 401 is the session's fault, a 429 is the
/// provider asking us to slow down, and everything else — a 403 for a lapsed
/// subscription included — is the provider being unavailable. `Retry-After` is
/// deliberately not read: retry timing belongs to the coordination layer.
fn provider_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let text = String::from_utf8_lossy(body);
    let status_kind = if status == 401 {
        Status::Unauthenticated
    } else if status == 429 {
        Status::RateLimited
    } else {
        Status::Unavailable
    };

    let snippet = truncate(&redactor.redact(&text), MAX_ERROR_CHARS);
    let mut message = match status_kind {
        Status::Unauthenticated => {
            format!("provider rejected the console session (HTTP {status})")
        }
        Status::RateLimited => format!("provider rate limited the request (HTTP {status})"),
        _ => format!("provider returned HTTP {status}"),
    };
    if !snippet.trim().is_empty() {
        message.push_str(": ");
        message.push_str(&snippet);
    }

    Failure {
        status: status_kind,
        message: truncate(&message, MAX_ERROR_CHARS),
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_TTL_SECS, WindowPayload, limits, usage_url, window_key_id};
    use quorgi_core::config::ProviderConfig;

    #[test]
    fn the_adapter_defaults_apply_when_nothing_is_configured() {
        let defaults = limits(None);

        assert_eq!(defaults.min_interval_secs, 60);
        assert_eq!(defaults.ttl_secs, 300);
        assert_eq!(defaults.ttl_secs, DEFAULT_TTL_SECS);
    }

    #[test]
    fn either_limit_can_be_overridden_on_its_own() {
        let only_ttl = ProviderConfig {
            min_interval_secs: None,
            ttl_secs: Some(900),
        };
        let both = ProviderConfig {
            min_interval_secs: Some(30),
            ttl_secs: Some(120),
        };

        assert_eq!(limits(Some(&only_ttl)).min_interval_secs, 60);
        assert_eq!(limits(Some(&only_ttl)).ttl_secs, 900);
        assert_eq!(limits(Some(&both)).min_interval_secs, 30);
        assert_eq!(limits(Some(&both)).ttl_secs, 120);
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
