//! The Codex adapter: one refresh, one or two GETs, normalised into the domain model.
//!
//! Codex exposes a usage endpoint at `/wham/usage` on its own hosts and at
//! `/api/codex/usage` on relays. The response carries both windows, the plan name,
//! the credit balance and the number of reset cards. When that count is present a
//! second GET to `/wham/rate-limit-reset-credits` (`/api/codex/rate-limit-reset-credits`
//! on relays) adds per-card expiry and status.
//!
//! A second request is issued only after a successful usage response. A failed detail
//! call degrades to the count alone: the refresh stays `ok`, keeps its `error: null`
//! and stores `cards: null`. An empty card list is stored as `cards: []`; the two
//! states stay distinguishable.
//!
//! One [`fetch`] call is one refresh, and a refresh may issue one or two requests.
//! Callers meter intervals and locks per refresh, never per request.
//!
//! Credentials are read, never written (ADR-0001). An unreadable or unparsable
//! credential is `misconfigured` and produces no request; an expired token is
//! `unauthenticated` and also produces no request.
//!
//! A non-2xx answer is classified rather than flattened: a 401 or a body naming
//! `token_expired` is `unauthenticated`, a 429 is `rate_limited`, and everything
//! else — 5xx, a transport error, a timeout, a malformed success body — is
//! `unavailable`. No mapping erases what the last good refresh observed.
//!
//! Numeric fields are read leniently (PRD C26): providers send the same value as a
//! JSON number or as a string holding one, and one unreadable value becomes unknown
//! rather than failing the whole body.

use std::collections::HashSet;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use toml_edit::Item;

use quorgi_core::config::ProviderConfig;
use quorgi_core::coordinator::Limits;
use quorgi_core::domain::{
    Account, Balance, CredentialKind, ErrorInfo, ResetCard, ResetCards, Snapshot, Status, Unit,
    Window,
};
use quorgi_core::normalise::{
    dedupe_id, duration_id, percentages, slug, timestamp_from_epoch, window_id, window_kind,
    window_name,
};
use quorgi_core::redact::Redactor;

use crate::http::{HttpClient, HttpError, HttpRequest};

/// Where Codex's own API lives when an account does not override it.
pub const DEFAULT_BASE_URL: &str = "https://chatgpt.com/backend-api";

/// One refresh per minute at most: Codex's numbers do not move faster than that.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 60;
/// Observed data older than five minutes is reported as stale.
pub const DEFAULT_TTL_SECS: u64 = 300;

const USER_AGENT: &str = concat!("quorgi/", env!("CARGO_PKG_VERSION"));
const MAX_ERROR_CHARS: usize = 200;

/// What one refresh produced, before it is stored.
struct Normalised {
    plan: Option<String>,
    windows: Vec<Window>,
    balance: Option<Balance>,
    reset_cards: Option<ResetCards>,
    source_time: Option<Timestamp>,
}

struct Failure {
    status: Status,
    message: String,
}

/// Fetches and normalises one account into the snapshot a surface reads.
///
/// This is the refresh unit: it may issue one request (no reset cards to detail, or a
/// failed usage call) or two (usage, then reset-card detail).
///
/// A failure keeps `previous`'s values and observation time; only the status and
/// the error change. This is the whole adapter contract.
pub fn fetch(
    account: &Account,
    previous: &Snapshot,
    http: &dyn HttpClient,
    now: Timestamp,
) -> Snapshot {
    let credentials = match credentials(account, now) {
        Ok(credentials) => credentials,
        Err(failure) => return failed(previous, failure),
    };
    let redactor = Redactor::new().with_secret(credentials.access_token.clone());

    let base = base_url(account);
    let response = match http.execute(&signed_get(&usage_url(&base), &credentials)) {
        Ok(response) => response,
        Err(error) => {
            return failed(
                previous,
                Failure {
                    status: Status::Unavailable,
                    message: describe_http_error(&error, &redactor),
                },
            );
        }
    };

    if !(200..300).contains(&response.status) {
        return failed(
            previous,
            provider_failure(response.status, &response.body, &redactor),
        );
    }

    let usage: UsageResponse = match serde_json::from_slice(&response.body) {
        Ok(usage) => usage,
        Err(_) => {
            return failed(
                previous,
                Failure {
                    status: Status::Unavailable,
                    message: format!(
                        "provider returned HTTP {} with malformed JSON",
                        response.status
                    ),
                },
            );
        }
    };

    let mut normalised = normalise(usage, now);
    if let Some(reset_cards) = normalised.reset_cards.as_mut() {
        reset_cards.cards = detail_cards(&base, &credentials, http);
    }

    Snapshot {
        account: account.id.clone(),
        provider: account.provider.clone(),
        status: Status::Ok,
        plan: normalised.plan,
        windows: normalised.windows,
        balance: normalised.balance,
        reset_cards: normalised.reset_cards,
        observed_at: Some(now),
        source_time: normalised.source_time,
        error: None,
    }
}

/// The coordination limits for a Codex account: adapter defaults, minus any
/// `[providers.codex]` override.
pub fn limits(overrides: Option<&ProviderConfig>) -> Limits {
    Limits::new(
        overrides
            .and_then(|config| config.min_interval_secs)
            .unwrap_or(DEFAULT_MIN_INTERVAL_SECS),
        overrides
            .and_then(|config| config.ttl_secs)
            .unwrap_or(DEFAULT_TTL_SECS),
    )
}

/// A GET carrying the credential of the same account, for either endpoint.
fn signed_get(url: &str, credentials: &Credentials) -> HttpRequest {
    let mut request = HttpRequest::get(url)
        .header(
            "Authorization",
            format!("Bearer {}", credentials.access_token),
        )
        .header("User-Agent", USER_AGENT);
    if let Some(account_id) = credentials.account_id.as_deref() {
        request = request.header("ChatGPT-Account-ID", account_id);
    }
    request
}

/// The per-card detail, or `None` when the endpoint did not answer usefully.
///
/// Any failure — transport, non-2xx, malformed body or an unreadable expiry — is
/// reported as `None`; the caller keeps the count from the usage response.
fn detail_cards(
    base: &str,
    credentials: &Credentials,
    http: &dyn HttpClient,
) -> Option<Vec<ResetCard>> {
    let response = http
        .execute(&signed_get(&reset_cards_url(base), credentials))
        .ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }

    let payload: ResetCardsResponse = serde_json::from_slice(&response.body).ok()?;
    payload
        .credits
        .into_iter()
        .map(ResetCardPayload::into_card)
        .collect()
}

/// The base URL an account asks for, or Codex's own host.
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

/// The usage path for one base URL: official hosts keep `backend-api`, relays use
/// the relay path. `backend-api` is never appended twice.
fn usage_url(base: &str) -> String {
    endpoint_url(base, "/wham/usage", "/api/codex/usage")
}

/// The reset-card detail path, one segment further than the usage path.
fn reset_cards_url(base: &str) -> String {
    endpoint_url(
        base,
        "/wham/rate-limit-reset-credits",
        "/api/codex/rate-limit-reset-credits",
    )
}

fn endpoint_url(base: &str, official_path: &str, relay_path: &str) -> String {
    let base = base.trim_end_matches('/');
    let after_scheme = base.split_once("://").map_or(base, |(_, rest)| rest);
    let host = after_scheme
        .split('/')
        .next()
        .unwrap_or(after_scheme)
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();

    if matches!(
        host.as_str(),
        "chatgpt.com" | "www.chatgpt.com" | "chat.openai.com"
    ) {
        let has_path = after_scheme
            .split_once('/')
            .is_some_and(|(_, path)| !path.is_empty());
        if has_path {
            format!("{base}{official_path}")
        } else {
            format!("{base}/backend-api{official_path}")
        }
    } else {
        format!("{base}{relay_path}")
    }
}

struct Credentials {
    access_token: String,
    account_id: Option<String>,
}

fn credentials(account: &Account, now: Timestamp) -> Result<Credentials, Failure> {
    match account.credential.kind {
        CredentialKind::File => {
            let Some(path) = account.credential.name.as_deref() else {
                return Err(misconfigured("credential file is not configured"));
            };

            let text = std::fs::read_to_string(path).map_err(|error| {
                misconfigured(format!(
                    "cannot read credential file {path}: {}",
                    error.kind()
                ))
            })?;

            let file: AuthFile = serde_json::from_str(&text)
                .map_err(|_| misconfigured(format!("cannot parse credential file {path}")))?;

            let tokens = file.tokens.unwrap_or_default();
            let access_token = tokens
                .access_token
                .filter(|token| !token.trim().is_empty())
                .ok_or_else(|| {
                    misconfigured(format!("credential file {path} has no access token"))
                })?;

            if jwt_expired(&access_token, now) {
                return Err(Failure {
                    status: Status::Unauthenticated,
                    message: format!("access token in {path} is expired"),
                });
            }

            Ok(Credentials {
                access_token,
                account_id: tokens.account_id.filter(|id| !id.trim().is_empty()),
            })
        }
        CredentialKind::Env => {
            let Some(name) = account.credential.name.as_deref() else {
                return Err(misconfigured(
                    "credential environment variable is not configured",
                ));
            };
            let access_token = std::env::var(name)
                .ok()
                .filter(|token| !token.trim().is_empty())
                .ok_or_else(|| misconfigured("credential environment variable is not set"))?;
            if jwt_expired(&access_token, now) {
                return Err(Failure {
                    status: Status::Unauthenticated,
                    message: "access token from the environment is expired".to_string(),
                });
            }
            Ok(Credentials {
                access_token,
                account_id: None,
            })
        }
        CredentialKind::Secret => Err(misconfigured(
            "secret credentials are not supported by the codex adapter yet",
        )),
        CredentialKind::None => Err(misconfigured("codex requires a credential")),
    }
}

fn misconfigured(message: impl Into<String>) -> Failure {
    Failure {
        status: Status::Misconfigured,
        message: message.into(),
    }
}

fn failed(previous: &Snapshot, failure: Failure) -> Snapshot {
    Snapshot::failed(previous, failure.status, ErrorInfo::new(failure.message))
}

/// The documented Codex `auth.json`, with only the fields this adapter reads.
#[derive(Debug, Default, Deserialize)]
struct AuthFile {
    tokens: Option<AuthTokens>,
}

#[derive(Debug, Default, Deserialize)]
struct AuthTokens {
    access_token: Option<String>,
    account_id: Option<String>,
}

/// An expired JWT is `unauthenticated`; anything that is not a JWT cannot be judged.
fn jwt_expired(token: &str, now: Timestamp) -> bool {
    jwt_expiry(token).is_some_and(|expiry| expiry <= now.as_second())
}

fn jwt_expiry(token: &str) -> Option<i64> {
    let mut parts = token.split('.');
    let (header, payload, signature) = (parts.next()?, parts.next()?, parts.next()?);
    if header.is_empty() || signature.is_empty() || parts.next().is_some() {
        return None;
    }

    let decoded = base64url_decode(payload)?;
    let value: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    value.get("exp")?.as_i64()
}

fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let mut accumulator = 0u32;
    let mut bits = 0u32;
    let mut out = Vec::with_capacity(input.len() * 3 / 4);

    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            b'=' => continue,
            _ => return None,
        } as u32;

        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((accumulator >> bits) as u8);
        }
    }

    Some(out)
}

/// The parsed numeric value of a JSON scalar, or `None` when it is not a number.
///
/// A string is read as a number because real responses carry values that way; a
/// non-finite result is unknown, never a value.
fn number_value(value: &serde_json::Value) -> Option<f64> {
    let parsed = match value {
        serde_json::Value::Number(number) => number.as_f64(),
        serde_json::Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    }?;
    parsed.is_finite().then_some(parsed)
}

/// A numeric field as `f64`: number or numeric string, anything else unknown.
fn lenient_number<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(number_value))
}

/// An integral value from the same lenient reading. A fractional or out-of-range
/// number is unknown: seconds and counts are not rounded into something else.
fn whole_value(value: &serde_json::Value) -> Option<f64> {
    number_value(value).filter(|number| number.fract() == 0.0)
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

fn lenient_count<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(whole_value)
        .and_then(|number| (number >= 0.0 && number <= u32::MAX as f64).then_some(number as u32)))
}

#[derive(Debug, Default, Deserialize)]
struct UsageResponse {
    plan_type: Option<String>,
    rate_limit: Option<RateLimit>,
    additional_rate_limits: Option<Vec<AdditionalLimit>>,
    credits: Option<Credits>,
    rate_limit_reset_credits: Option<ResetCredits>,
    /// The provider's own observation time, when it sends one.
    as_of: Option<String>,
}

#[derive(Debug, Default, Clone, Deserialize)]
struct RateLimit {
    primary_window: Option<WindowPayload>,
    secondary_window: Option<WindowPayload>,
}

#[derive(Debug, Default, Clone, Deserialize)]
struct WindowPayload {
    #[serde(default, deserialize_with = "lenient_number")]
    used_percent: Option<f64>,
    #[serde(default, deserialize_with = "lenient_number")]
    used: Option<f64>,
    #[serde(default, deserialize_with = "lenient_number")]
    limit: Option<f64>,
    #[serde(default, deserialize_with = "lenient_seconds")]
    limit_window_seconds: Option<u64>,
    #[serde(default, deserialize_with = "lenient_number")]
    reset_after: Option<f64>,
    #[serde(default, deserialize_with = "lenient_number")]
    reset_after_seconds: Option<f64>,
    #[serde(default, deserialize_with = "lenient_epoch")]
    reset_at: Option<i64>,
    starts_at: Option<String>,
    expires_at: Option<String>,
    name: Option<String>,
    key: Option<String>,
}

impl WindowPayload {
    fn reset_seconds(&self) -> Option<i64> {
        self.reset_after
            .or(self.reset_after_seconds)
            .filter(|seconds| seconds.is_finite())
            .map(|seconds| seconds.round() as i64)
    }
}

#[derive(Debug, Default, Clone, Deserialize)]
struct AdditionalLimit {
    limit_name: Option<String>,
    rate_limit: Option<RateLimit>,
    #[serde(flatten)]
    window: WindowPayload,
}

#[derive(Debug, Default, Deserialize)]
struct Credits {
    #[serde(default, deserialize_with = "lenient_number")]
    balance: Option<f64>,
    unlimited: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct ResetCredits {
    #[serde(default, deserialize_with = "lenient_count")]
    available_count: Option<u32>,
}

/// The detail endpoint's body. The remaining per-card fields are outside the contract.
#[derive(Debug, Deserialize)]
struct ResetCardsResponse {
    credits: Vec<ResetCardPayload>,
}

#[derive(Debug, Deserialize)]
struct ResetCardPayload {
    /// The provider's own status string, kept as sent.
    status: String,
    /// `null` means the card never expires.
    expires_at: Option<String>,
}

impl ResetCardPayload {
    fn into_card(self) -> Option<ResetCard> {
        let expires_at = match self.expires_at {
            Some(text) => Some(parse_timestamp(&text)?),
            None => None,
        };
        Some(ResetCard {
            expires_at,
            status: self.status,
        })
    }
}

fn normalise(usage: UsageResponse, now: Timestamp) -> Normalised {
    let mut used_ids = HashSet::new();
    let mut windows = Vec::new();

    if let Some(rate_limit) = usage.rate_limit.as_ref() {
        if let Some(payload) = rate_limit.primary_window.as_ref() {
            windows.push(build_window(payload, None, None, true, now, &mut used_ids));
        }
        if let Some(payload) = rate_limit.secondary_window.as_ref() {
            windows.push(build_window(payload, None, None, false, now, &mut used_ids));
        }
    }

    for limit in usage.additional_rate_limits.unwrap_or_default() {
        let payload = limit
            .rate_limit
            .as_ref()
            .and_then(|rate_limit| rate_limit.primary_window.as_ref())
            .unwrap_or(&limit.window)
            .clone();

        // An additional window is identified by its name when it has one; only an
        // unnamed entry falls back to its duration, which may collide with a main
        // window and take a numeric suffix.
        let id_base = limit
            .limit_name
            .as_deref()
            .map(slug)
            .filter(|slug| !slug.is_empty())
            .or_else(|| payload.limit_window_seconds.map(duration_id));

        windows.push(build_window(
            &payload,
            limit.limit_name.as_deref(),
            id_base,
            false,
            now,
            &mut used_ids,
        ));
    }

    Normalised {
        plan: usage.plan_type,
        windows,
        balance: balance(usage.credits.as_ref()),
        reset_cards: reset_cards(usage.rate_limit_reset_credits.as_ref()),
        source_time: usage.as_of.as_deref().and_then(parse_timestamp),
    }
}

fn build_window(
    payload: &WindowPayload,
    display_name: Option<&str>,
    id_base: Option<String>,
    primary: bool,
    now: Timestamp,
    used_ids: &mut HashSet<String>,
) -> Window {
    let base_id = id_base.unwrap_or_else(|| {
        window_id(
            payload.key.as_deref(),
            payload.limit_window_seconds,
            payload.name.as_deref().or(display_name),
        )
    });
    let name = window_name(payload.name.as_deref().or(display_name), &base_id);
    let id = dedupe_id(base_id, used_ids);

    let starts_at = payload.starts_at.as_deref().and_then(parse_timestamp);
    let expires_at = payload.expires_at.as_deref().and_then(parse_timestamp);
    let resets_at = payload.reset_at.and_then(timestamp_from_epoch).or_else(|| {
        payload
            .reset_seconds()
            .and_then(|seconds| timestamp_from_epoch(now.as_second().saturating_add(seconds)))
    });

    let (used_percent, remaining_percent) =
        percentages(payload.used_percent, payload.used, payload.limit);

    Window {
        id,
        name,
        primary,
        kind: window_kind(starts_at, expires_at),
        duration_secs: payload.limit_window_seconds,
        anchor: None,
        starts_at,
        resets_at,
        expires_at,
        used: None,
        limit: None,
        remaining: None,
        used_percent,
        remaining_percent,
    }
}

fn balance(credits: Option<&Credits>) -> Option<Balance> {
    let credits = credits?;
    if credits.unlimited == Some(true) {
        return None;
    }
    credits.balance.map(|value| Balance {
        value,
        unit: Unit::Credits,
    })
}

fn reset_cards(reset_credits: Option<&ResetCredits>) -> Option<ResetCards> {
    let count = reset_credits?.available_count?;
    Some(ResetCards { count, cards: None })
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
/// A 401 — or any body naming `token_expired` — is the credential's fault; a 429 is
/// the provider asking us to slow down; everything else is the provider being
/// unavailable. `Retry-After` is deliberately not read: retry timing belongs to the
/// coordination layer, and the header must never become data.
fn provider_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let text = String::from_utf8_lossy(body);
    let status_kind = if status == 401 || text.contains("token_expired") {
        Status::Unauthenticated
    } else if status == 429 {
        Status::RateLimited
    } else {
        Status::Unavailable
    };

    let snippet = truncate(&redactor.redact(&text), MAX_ERROR_CHARS);
    let mut message = match status_kind {
        Status::Unauthenticated => format!("provider rejected the access token (HTTP {status})"),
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
    use super::{base64url_decode, jwt_expired, limits, reset_cards_url, usage_url};
    use jiff::Timestamp;
    use quorgi_core::config::ProviderConfig;

    #[test]
    fn the_adapter_defaults_apply_when_nothing_is_configured() {
        let defaults = limits(None);

        assert_eq!(defaults.min_interval_secs, 60);
        assert_eq!(defaults.ttl_secs, 300);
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
    fn official_hosts_keep_the_backend_api_segment() {
        assert_eq!(
            usage_url("https://chatgpt.com/backend-api"),
            "https://chatgpt.com/backend-api/wham/usage"
        );
        assert_eq!(
            usage_url("https://chat.openai.com/backend-api"),
            "https://chat.openai.com/backend-api/wham/usage"
        );
        assert_eq!(
            usage_url("https://chatgpt.com"),
            "https://chatgpt.com/backend-api/wham/usage"
        );
    }

    #[test]
    fn a_relay_uses_the_relay_path() {
        assert_eq!(
            usage_url("https://relay.example.com"),
            "https://relay.example.com/api/codex/usage"
        );
    }

    #[test]
    fn the_detail_endpoint_follows_the_same_host_rules() {
        assert_eq!(
            reset_cards_url("https://chatgpt.com/backend-api"),
            "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits"
        );
        assert_eq!(
            reset_cards_url("https://chatgpt.com"),
            "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits"
        );
        assert_eq!(
            reset_cards_url("https://relay.example.com"),
            "https://relay.example.com/api/codex/rate-limit-reset-credits"
        );
    }

    #[test]
    fn a_backend_api_segment_is_not_added_again() {
        assert_eq!(
            usage_url("https://chatgpt.com/backend-api/backend-api"),
            "https://chatgpt.com/backend-api/backend-api/wham/usage"
        );
    }

    #[test]
    fn an_expired_jwt_is_detected() {
        let token = synthetic_jwt(1_700_000_000);
        let now: Timestamp = "2026-11-13T00:00:00Z".parse().expect("timestamp");

        assert!(jwt_expired(&token, now));
        assert!(!jwt_expired("redacted-access-token", now));
    }

    fn synthetic_jwt(exp: i64) -> String {
        let payload = format!("{{\"exp\":{exp}}}");
        format!(
            "eyJhbGciOiJub25lIn0.{}.signature",
            base64url_encode(payload.as_bytes())
        )
    }

    fn base64url_encode(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ];
            let value = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            out.push(ALPHABET[(value >> 18 & 63) as usize] as char);
            out.push(ALPHABET[(value >> 12 & 63) as usize] as char);
            if chunk.len() > 1 {
                out.push(ALPHABET[(value >> 6 & 63) as usize] as char);
            }
            if chunk.len() > 2 {
                out.push(ALPHABET[(value & 63) as usize] as char);
            }
        }
        out
    }

    #[test]
    fn base64url_round_trips() {
        assert_eq!(
            base64url_decode(&base64url_encode(b"{\"exp\":123}")),
            Some(b"{\"exp\":123}".to_vec())
        );
    }
}
