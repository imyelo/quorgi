//! The Z.ai GLM adapter: one GET, provider-named quota windows, no balance.
//!
//! Z.ai answers `/api/monitor/usage/quota/limit` on `https://api.z.ai`, and the same
//! path on the domestic host `https://open.bigmodel.cn`. An account may override the
//! host with `options.base_url`; nothing is inferred from the key, so the host is
//! either the international default or whatever the account names.
//!
//! The credential is the bare API key in `Authorization`, with no `Bearer` prefix. A
//! missing or blank key is `misconfigured` and costs no request: the adapter is the
//! only place that knows this provider needs one.
//!
//! One refresh is one request. The response describes the account's quota windows in
//! the provider's own terms — a 5-hour window, a weekly one, a monthly one — and the
//! adapter keeps those names. A window's id is the provider's key when it sends one,
//! else its duration, else its name slug (PRD C2); the display name stays the
//! provider's word for it.
//!
//! `nextResetTime` is documented as a **millisecond** epoch, so it is converted by
//! that meaning through [`Timestamp::from_millisecond`] — never by guessing from the
//! number's magnitude. A seconds-typed field, when one appears, is read as seconds.
//!
//! Percentages follow the same rule as every other number here: the provider's own
//! percentage wins; one is derived from `used`/`limit` only when it is absent, and
//! only from a positive limit. A limit the provider did not send stays absent — a
//! window with usage and no limit gets no percentage rather than an invented bound.
//! No balance is produced: the endpoint reports quota usage, not money or credits,
//! and a figure derived from a percentage would be our arithmetic.
//!
//! Failures use the shared mapping and add no status of their own: 401 is
//! `unauthenticated`, 429 is `rate_limited`, and everything else — 5xx, a transport
//! error, a timeout, a malformed success body — is `unavailable`. Zhipu-family APIs
//! sometimes answer HTTP 200 with a failure envelope (`code`, `success`, `msg`), so a
//! body-level 401 or 429 is classified the same way instead of being read as an
//! empty quota.
//!
//! Numeric fields are read leniently (PRD C26): a JSON string holding a number is a
//! number, one unreadable value is unknown, and unknown fields are ignored.
//!
//! # Confidence in the shape
//!
//! Every fixture this adapter is tested against is synthetic: no live traffic was
//! captured, so field names beyond the documented endpoint, bare-key auth and
//! `nextResetTime` are inferred from public documentation and neighbouring Zhipu
//! APIs. The response is read through a permissive envelope (`data.limits`, or a
//! top-level `limits`, with common aliases per field) and each window entry is parsed
//! on its own, so a wrong guess about one name costs one field, not the body. The
//! ticket carries a live-smoke box listing exactly what a capture should confirm.

use std::collections::HashSet;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use toml_edit::Item;

use quorgi_core::config::ProviderConfig;
use quorgi_core::coordinator::RefreshPolicy;
use quorgi_core::domain::{
    Account, Amount, Failure, Observation, Status, Unit, Window, WindowKind,
};
use quorgi_core::normalise::{
    dedupe_id, percentages, slug, timestamp_from_epoch, window_id, window_name,
};
use quorgi_core::redact::Redactor;

use crate::http::{HttpError, HttpRequest};

/// The refresh context lives in [`crate`]; this re-export keeps `zai::FetchContext`
/// working for callers that name it.
pub use crate::FetchContext;

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "zai";

/// Where Z.ai's quota API lives when an account does not override it.
pub const DEFAULT_BASE_URL: &str = "https://api.z.ai";

/// The mainland host. An account selects it with `base_url`; the adapter cannot tell
/// which host issued a key, so it never guesses.
pub const DOMESTIC_BASE_URL: &str = "https://open.bigmodel.cn";

/// The quota path, identical on both hosts.
pub const QUOTA_PATH: &str = "/api/monitor/usage/quota/limit";

/// One refresh per minute at most.
///
/// The 5-hour window is the fastest-moving number this provider has, and a percent of
/// it is about three minutes of usage. A one-minute floor still lets an explicit
/// `get` after a burst show the change that prompted it, while bounding the worst
/// case at one request a minute per account.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 60;

/// Data older than five minutes is reported as stale.
///
/// Five minutes is one sixtieth of the shortest window: a bar five minutes behind
/// cannot hide a change a person would act on, and it keeps an implicit query from
/// re-fetching data that has not moved.
pub const DEFAULT_TTL_SECS: u64 = 300;

const USER_AGENT: &str = concat!("quorgi/", env!("CARGO_PKG_VERSION"));
const MAX_ERROR_CHARS: usize = 200;

/// Fetches and normalises one account: provider data, or the failure that explains it.
///
/// One call is one refresh and one request. The adapter knows nothing about a
/// previous snapshot; the caller merges.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    // Core deliberately does not decide whether a provider needs a credential, so the
    // adapter that does says so here. A blank value is the same as none: it would only
    // reach the provider as a rejected header.
    let Some(key) = ctx
        .credential
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
    else {
        return Err(Failure::misconfigured(
            "the zai provider needs an API key, and this account declares none",
        ));
    };

    let redactor = Redactor::new().with_secret(key.to_owned());
    let url = quota_url(&base_url(account));

    let response = match ctx.http.execute(&signed_get(&url, key)) {
        Ok(response) => response,
        Err(error) => {
            return Err(Failure {
                status: Status::Unavailable,
                message: describe_http_error(&error, &redactor),
            });
        }
    };

    let parsed = serde_json::from_slice::<QuotaResponse>(&response.body).ok();

    // A body the provider marked as failed is classified even under HTTP 200: the
    // envelope is the provider's own verdict on the request.
    if let Some(failure) = parsed
        .as_ref()
        .and_then(|body| envelope_failure(body, response.status, &redactor))
    {
        return Err(failure);
    }

    if !(200..300).contains(&response.status) {
        return Err(raw_failure(response.status, &response.body, &redactor));
    }

    let Some(body) = parsed else {
        return Err(Failure {
            status: Status::Unavailable,
            message: format!(
                "provider returned HTTP {} with malformed JSON",
                response.status
            ),
        });
    };

    Ok(normalise(&body, ctx.now))
}

/// The coordination limits for a Z.ai account: adapter defaults, minus any
/// `[providers.zai]` override.
pub fn limits(overrides: Option<&ProviderConfig>) -> RefreshPolicy {
    crate::policy(DEFAULT_MIN_INTERVAL_SECS, DEFAULT_TTL_SECS, overrides)
}

/// The one GET a refresh makes: the bare key, an explicit JSON accept, and quorgi's
/// own user agent.
fn signed_get(url: &str, key: &str) -> HttpRequest {
    HttpRequest::get(url)
        .header("Authorization", key)
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT)
}

/// The base URL an account asks for, or the international host.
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

/// The quota endpoint for one base URL. A base that already names the endpoint is
/// used as it is, so a pasted full URL does not grow a second path.
fn quota_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with(QUOTA_PATH) {
        base.to_string()
    } else {
        format!("{base}{QUOTA_PATH}")
    }
}

/// A millisecond epoch as an instant.
///
/// `nextResetTime` is in milliseconds by contract, so the conversion follows the
/// field, not the magnitude: a 1970-era millisecond value is still a millisecond
/// value. Non-positive input is a sentinel, not an instant, and stays absent.
fn timestamp_from_millisecond(milliseconds: i64) -> Option<Timestamp> {
    if milliseconds <= 0 {
        return None;
    }
    Timestamp::from_millisecond(milliseconds).ok()
}

// --- Envelope -----------------------------------------------------------------

/// The response envelope. Only the fields quorgi acts on are named; `data` and the
/// window list stay as JSON values so one unexpected shape cannot fail the body.
#[derive(Debug, Default, Deserialize)]
struct QuotaResponse {
    /// Zhipu-family APIs report a status here, sometimes under HTTP 200.
    #[serde(default, deserialize_with = "lenient_number")]
    code: Option<f64>,
    #[serde(default, deserialize_with = "lenient_bool")]
    success: Option<bool>,
    /// The provider's own explanation for a refused request.
    #[serde(default, deserialize_with = "lenient_text")]
    msg: Option<String>,
    data: Option<serde_json::Value>,
    /// The window list when the body carries it without a `data` envelope.
    #[serde(default, alias = "windows")]
    limits: Option<serde_json::Value>,
}

impl QuotaResponse {
    /// The window entries, wherever the envelope put them. Non-array values are an
    /// absent list, never an error.
    fn limit_entries(&self) -> &[serde_json::Value] {
        let from_data = self.data.as_ref().and_then(|data| {
            ["limits", "windows"]
                .iter()
                .find_map(|name| data.get(*name))
                .and_then(serde_json::Value::as_array)
        });

        from_data
            .or_else(|| self.limits.as_ref().and_then(serde_json::Value::as_array))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// The plan label, when the provider sends a string. Z.ai's own spelling is not
    /// part of the contract, so a number or an object here is simply not a plan.
    fn plan(&self) -> Option<String> {
        let data = self.data.as_ref()?;
        ["plan", "planName", "plan_name", "level"]
            .iter()
            .find_map(|name| data.get(*name).and_then(serde_json::Value::as_str))
            .map(str::trim)
            .filter(|plan| !plan.is_empty())
            .map(str::to_string)
    }
}

/// One quota window as the provider described it. Every field is optional and lenient:
/// a provider that stops sending a field costs that field, not the window.
#[derive(Debug, Default, Clone, Deserialize)]
struct LimitPayload {
    /// The provider's stable key for this window, when it sends one.
    #[serde(
        default,
        alias = "windowKey",
        alias = "window_key",
        deserialize_with = "lenient_text"
    )]
    key: Option<String>,
    /// The provider's own display name: `5h`, `Weekly`, `Monthly`.
    #[serde(
        default,
        alias = "label",
        alias = "title",
        deserialize_with = "lenient_text"
    )]
    name: Option<String>,
    /// The provider's kind label (`TOKENS_LIMIT`, `TIME_LIMIT`, ...). Used only as a
    /// last-resort id and as a display fallback; it is not interpreted.
    #[serde(rename = "type", default, deserialize_with = "lenient_text")]
    kind: Option<String>,
    /// The share of the window already used, 0–100, as the provider states it.
    #[serde(
        default,
        alias = "percent",
        alias = "usedPercent",
        alias = "used_percent",
        deserialize_with = "lenient_number"
    )]
    percentage: Option<f64>,
    #[serde(default, deserialize_with = "lenient_number")]
    used: Option<f64>,
    #[serde(default, alias = "total", deserialize_with = "lenient_number")]
    limit: Option<f64>,
    /// The documented reset field: a millisecond epoch.
    #[serde(default, alias = "nextResetTime", deserialize_with = "lenient_epoch")]
    next_reset_time: Option<i64>,
    /// A seconds-typed absolute reset, when a variant of the API sends one.
    #[serde(
        default,
        alias = "resetTime",
        alias = "reset_at",
        deserialize_with = "lenient_epoch"
    )]
    resets_at_seconds: Option<i64>,
    /// A relative reset in seconds, counted from the observation moment.
    #[serde(
        default,
        alias = "resetAfterSeconds",
        alias = "resetAfter",
        deserialize_with = "lenient_seconds"
    )]
    reset_after_seconds: Option<u64>,
    /// The window's length, when the provider states it.
    #[serde(
        default,
        alias = "windowSeconds",
        alias = "windowSecs",
        alias = "durationSeconds",
        alias = "periodSeconds",
        deserialize_with = "lenient_seconds"
    )]
    window_seconds: Option<u64>,
}

impl LimitPayload {
    /// When this window resets: the documented millisecond field first, then a
    /// seconds-typed instant, then a relative countdown.
    fn resets_at(&self, now: Timestamp) -> Option<Timestamp> {
        self.next_reset_time
            .and_then(timestamp_from_millisecond)
            .or_else(|| {
                self.resets_at_seconds
                    .filter(|seconds| *seconds > 0)
                    .and_then(timestamp_from_epoch)
            })
            .or_else(|| {
                self.reset_after_seconds
                    .map(|seconds| {
                        let seconds = i64::try_from(seconds).unwrap_or(i64::MAX);
                        now.as_second().saturating_add(seconds)
                    })
                    .and_then(timestamp_from_epoch)
            })
    }
}

// --- Normalisation ------------------------------------------------------------

fn normalise(body: &QuotaResponse, now: Timestamp) -> Observation {
    let mut used_ids = HashSet::new();
    let mut windows: Vec<Window> = body
        .limit_entries()
        .iter()
        .filter_map(|entry| serde_json::from_value::<LimitPayload>(entry.clone()).ok())
        .map(|payload| build_window(&payload, now, &mut used_ids))
        .collect();

    mark_primary(&mut windows);

    Observation {
        plan: body.plan(),
        windows,
        // The quota endpoint reports usage, not money or credits. Nothing here is a
        // balance, so nothing is produced.
        balances: Vec::new(),
        reset_cards: None,
        // The provider sends no observation time of its own; `observed_at` is the
        // moment quorgi read the answer.
        source_time: None,
    }
}

fn build_window(payload: &LimitPayload, now: Timestamp, used_ids: &mut HashSet<String>) -> Window {
    let mut base_id = window_id(
        payload.key.as_deref(),
        payload.window_seconds,
        payload.name.as_deref(),
    );

    // `window_id` answers "window" only when the entry had no key, no duration and no
    // name. The provider's own kind label is then the last stable thing it gave us.
    if base_id == "window" {
        base_id = payload
            .kind
            .as_deref()
            .map(slug)
            .filter(|kind| !kind.is_empty())
            .unwrap_or(base_id);
    }

    let name = window_name(
        payload.name.as_deref().or(payload.kind.as_deref()),
        &base_id,
    );
    let id = dedupe_id(base_id, used_ids);
    let (used_percent, remaining_percent) =
        percentages(payload.percentage, payload.used, payload.limit);

    Window {
        id,
        name,
        primary: false,
        kind: WindowKind::Recurring,
        duration_secs: payload.window_seconds,
        anchor: None,
        starts_at: None,
        resets_at: payload.resets_at(now),
        expires_at: None,
        // The provider's counts are kept as they arrived. Z.ai does not say what they
        // count, so the unit stays unknown rather than being guessed.
        used: unknown_unit(payload.used),
        limit: unknown_unit(payload.limit),
        // No remainder is sent, and a subtraction would be our number, not theirs.
        remaining: None,
        used_percent,
        remaining_percent,
    }
}

/// Designates the account's representative window: the shortest one, since Z.ai's
/// 5-hour window is the number a person watches (PRD, `Window::primary`). When no
/// window states a duration, the first one is primary; an empty list stays empty.
fn mark_primary(windows: &mut [Window]) {
    let chosen = windows
        .iter()
        .enumerate()
        .min_by_key(|(index, window)| (window.duration_secs.unwrap_or(u64::MAX), *index))
        .map(|(index, _)| index);

    if let Some(index) = chosen {
        windows[index].primary = true;
    }
}

/// A provider count whose unit the provider did not name.
fn unknown_unit(value: Option<f64>) -> Option<Amount> {
    value.map(|value| Amount {
        value,
        unit: Unit::Unknown,
    })
}

// --- Lenient scalars (PRD C26) ------------------------------------------------

/// The parsed numeric value of a JSON scalar, or `None` when it is not a number.
fn number_value(value: &serde_json::Value) -> Option<f64> {
    let parsed = match value {
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    parsed.is_finite().then_some(parsed)
}

/// An integral value from the same lenient reading. A fractional or out-of-range
/// number is unknown: seconds and counts are not rounded into something else.
fn whole_value(value: &serde_json::Value) -> Option<f64> {
    number_value(value).filter(|number| number.fract() == 0.0)
}

fn lenient_number<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(number_value))
}

fn lenient_seconds<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(whole_value)
        .and_then(|number| (number >= 0.0 && number <= u64::MAX as f64).then_some(number as u64)))
}

fn lenient_epoch<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(whole_value).and_then(|number| {
        (number >= i64::MIN as f64 && number <= i64::MAX as f64).then_some(number as i64)
    }))
}

/// A text field: a string as sent, a bare number as its decimal form, anything else
/// unknown. A wrong type here must not cost the rest of the body.
fn lenient_text<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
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

fn lenient_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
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

// --- Failures -----------------------------------------------------------------

/// What a body says when it did not answer: an HTTP status outside 2xx, or a success
/// status carrying the provider's own failure envelope.
///
/// The code inside the body uses the same mapping as the HTTP status — 401 is the
/// key's fault, 429 is the provider asking for less traffic, everything else is the
/// provider being unavailable — because a status is a status wherever it is written.
fn envelope_failure(
    body: &QuotaResponse,
    http_status: u16,
    redactor: &Redactor,
) -> Option<Failure> {
    let code = body
        .code
        .filter(|code| code.is_finite())
        .map(|code| code.round() as i64);

    let refused = !(200..300).contains(&http_status)
        || matches!(body.success, Some(false))
        || code.is_some_and(|code| code >= 400);

    if !refused {
        return None;
    }

    let status = match (http_status, code) {
        (401, _) | (_, Some(401)) => Status::Unauthenticated,
        (429, _) | (_, Some(429)) => Status::RateLimited,
        _ => Status::Unavailable,
    };

    let location = match code.filter(|code| *code != i64::from(http_status)) {
        Some(code) => format!("HTTP {http_status}, body code {code}"),
        None => format!("HTTP {http_status}"),
    };
    let mut message = match status {
        Status::Unauthenticated => format!("provider rejected the API key ({location})"),
        Status::RateLimited => format!("provider rate limited the request ({location})"),
        _ => format!("provider returned {location}"),
    };

    if let Some(detail) = body.msg.as_deref() {
        let snippet = truncate(&redactor.redact(detail), MAX_ERROR_CHARS / 2);
        if !snippet.trim().is_empty() {
            message.push_str(": ");
            message.push_str(&snippet);
        }
    }

    Some(Failure {
        status,
        message: truncate(&message, MAX_ERROR_CHARS),
    })
}

/// The fallback for a body that was not the provider's envelope at all — a proxy's
/// HTML page, a truncated answer — so only the status can classify it.
fn raw_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let text = String::from_utf8_lossy(body);
    let kind = if status == 401 {
        Status::Unauthenticated
    } else if status == 429 {
        Status::RateLimited
    } else {
        Status::Unavailable
    };

    let snippet = truncate(&redactor.redact(&text), MAX_ERROR_CHARS);
    let mut message = match kind {
        Status::Unauthenticated => format!("provider rejected the API key (HTTP {status})"),
        Status::RateLimited => format!("provider rate limited the request (HTTP {status})"),
        _ => format!("provider returned HTTP {status}"),
    };
    if !snippet.trim().is_empty() {
        message.push_str(": ");
        message.push_str(&snippet);
    }

    Failure {
        status: kind,
        message: truncate(&message, MAX_ERROR_CHARS),
    }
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
    use super::{DOMESTIC_BASE_URL, limits, quota_url};
    use quorgi_core::config::ProviderConfig;

    #[test]
    fn the_adapter_defaults_apply_when_nothing_is_configured() {
        let defaults = limits(None);

        assert_eq!(defaults.min_interval_secs, 60);
        assert_eq!(defaults.ttl_secs, 300);
        assert!(
            defaults.ttl_secs >= defaults.min_interval_secs,
            "data would be stale before it may be refreshed"
        );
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
    fn both_hosts_carry_the_quota_path() {
        assert_eq!(
            quota_url("https://api.z.ai"),
            "https://api.z.ai/api/monitor/usage/quota/limit"
        );
        assert_eq!(
            quota_url(DOMESTIC_BASE_URL),
            "https://open.bigmodel.cn/api/monitor/usage/quota/limit"
        );
    }

    #[test]
    fn a_base_url_naming_the_endpoint_is_not_extended_again() {
        assert_eq!(
            quota_url("https://api.z.ai/api/monitor/usage/quota/limit/"),
            "https://api.z.ai/api/monitor/usage/quota/limit"
        );
        assert_eq!(
            quota_url("https://gateway.example.com/zai/"),
            "https://gateway.example.com/zai/api/monitor/usage/quota/limit"
        );
    }
}
