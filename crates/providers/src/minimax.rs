//! The MiniMax adapter: one refresh, one or two GETs, normalised into the domain model.
//!
//! MiniMax serves the token plan at `/v1/token_plan/remains` on two hosts: the
//! international `api.minimax.io` and the domestic `api.minimaxi.com`. A key belongs
//! to one region, so the second host is a fallback rather than a mirror: the
//! international host is asked first, and the domestic one only after that attempt
//! failed. The fallback happens exactly once — one refresh issues at most two
//! requests — and a failure that survives both names both attempts. An account that
//! sets `options.base_url` names its own host: that host is asked once and the
//! fallback is off, because a caller who names a host is not asking for a guess.
//!
//! A coding plan reports two windows, the five-hour interval and the week. The
//! provider may mark one of them primary; when it does not, the shortest window is
//! primary, because that is the one whose exhaustion the user feels first. A window
//! whose `status` is `3` means "this window does not apply to this plan": it is
//! dropped — not an error, not a zero, no window at all.
//!
//! # What is known and what is inferred
//!
//! Confident, from the PRD and established facts: the two hosts, the path, Bearer
//! key auth, the five-hour and weekly windows, `status == 3` meaning not applicable,
//! the single fallback, and `base_url` overriding it.
//!
//! Inferred, from public documentation rather than a live capture: the envelope
//! (`data` wrapping the window list, `base_resp` carrying a provider status code),
//! the per-window field names, `reset_at` in epoch seconds, and the error codes
//! `1004` / `1013`. Both the fixtures and this parser are written against that
//! inferred shape and stay tolerant where they can: unknown envelope keys are
//! ignored, numeric fields are read from numbers or numeric strings (C26), and usual
//! alternative field names are accepted as aliases.
//!
//! # The live smoke, once the owner authorises a real call
//!
//! Not run yet, and nothing here should be trusted as a capture until it is. One
//! request with a real key against `https://api.minimax.io/v1/token_plan/remains`
//! settles, in order of how much would change:
//!
//! - the envelope: is the window list under `data`, at the root, or under another
//!   key, and does `base_resp.status_code` exist at all;
//! - the window keys and their spelling — `interval` and `weekly` are the words the
//!   PRD uses, not necessarily the ones the response uses;
//! - the unit of `reset_at`: seconds, milliseconds, or a formatted string;
//! - whether `status` arrives as a number and whether `3` is the only value that
//!   means "not applicable";
//! - whether a domestic key really is refused with 401 on the international host,
//!   which is the whole reason the fallback exists;
//! - whether the counts are tokens, requests, or something the provider never names.
//!
//! Numeric fields are read leniently (PRD C26): a value the provider sends as a
//! string is still a value, and one unreadable value becomes unknown instead of
//! costing the whole body.
//!
//! The adapter only fetches and normalises. It is handed a credential core already
//! resolved ([`quorgi_core::credential`]) and keeps no memory of an earlier
//! snapshot: merging cached values is the coordinator's job.

use std::collections::HashSet;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use toml_edit::Item;

use quorgi_core::config::ProviderConfig;
use quorgi_core::coordinator::RefreshPolicy;
use quorgi_core::domain::{Account, Amount, Failure, Observation, Status, Unit, Window};
use quorgi_core::normalise::{
    dedupe_id, percentages, slug, timestamp_from_epoch, window_id, window_kind, window_name,
};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::http::HttpRequest;

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "minimax";

/// The host a key issued outside mainland China is expected to work on.
pub const INTERNATIONAL_BASE_URL: &str = "https://api.minimax.io";
/// The host a domestic key is expected to work on.
pub const DOMESTIC_BASE_URL: &str = "https://api.minimaxi.com";

/// One refresh per minute at most: a plan's counters move with every request, but no
/// surface needs them finer than this, and the worst case is two requests per refresh.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 60;
/// Five minutes old data still reads as current for a window measured in hours and
/// days; a shorter ttl would spend requests to redraw the same two numbers.
pub const DEFAULT_TTL_SECS: u64 = 300;

/// The path both hosts serve the token plan at.
const REMAINS_PATH: &str = "/v1/token_plan/remains";

const USER_AGENT: &str = concat!("quorgi/", env!("CARGO_PKG_VERSION"));
/// The whole failure message, which must leave room for both attempts.
const MAX_ERROR_CHARS: usize = 400;
/// One attempt's quoted body. Short on purpose: the second attempt has to fit too.
const SNIPPET_CHARS: usize = 120;
/// The provider's "this window does not apply to this plan" status.
const STATUS_NOT_APPLICABLE: i64 = 3;
/// The interval window's length.
const FIVE_HOUR_SECS: u64 = 5 * 3_600;
/// The weekly window's length.
const WEEK_SECS: u64 = 7 * 86_400;

/// Fetches and normalises one account: provider data, or the failure that explains it.
///
/// This is the refresh unit: it issues one request when the account names its own
/// host, and at most two when it does not.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    // MiniMax takes an API key. Core deliberately does not decide that: `kind = "none"`
    // is a legitimate credential for a provider that takes none, so the adapter that
    // needs one is the one that says so.
    let Some(token) = ctx.credential.access_token.as_deref() else {
        return Err(Failure::misconfigured(
            "the minimax provider needs a credential, and this account declares none",
        ));
    };

    let redactor = Redactor::new().with_secret(token.to_owned());
    let mut attempts = Vec::new();

    for base in base_urls(account) {
        match refresh_from(base, token, ctx, &redactor) {
            Ok(observation) => return Ok(observation),
            Err(failure) => attempts.push((base, failure)),
        }
    }

    Err(combined_failure(attempts))
}

/// The coordination limits for a MiniMax account: adapter defaults, minus any
/// `[providers.minimax]` override.
pub fn limits(overrides: Option<&ProviderConfig>) -> RefreshPolicy {
    crate::policy(DEFAULT_MIN_INTERVAL_SECS, DEFAULT_TTL_SECS, overrides)
}

/// The hosts to try, in order: the account's own when it named one, else international
/// then domestic. A named host is tried alone — the fallback is for callers who let
/// this adapter choose.
fn base_urls(account: &Account) -> Vec<&str> {
    match base_override(account) {
        Some(base) => vec![base],
        None => vec![INTERNATIONAL_BASE_URL, DOMESTIC_BASE_URL],
    }
}

/// The `options.base_url` an account names, if any.
fn base_override(account: &Account) -> Option<&str> {
    account
        .options
        .get("base_url")
        .and_then(Item::as_str)
        .map(str::trim)
        .filter(|base| !base.is_empty())
}

/// The token-plan URL for one base URL. A trailing slash is not doubled.
fn remains_url(base: &str) -> String {
    format!("{}{REMAINS_PATH}", base.trim_end_matches('/'))
}

/// One attempt against one host: data, or the failure that host answered with.
fn refresh_from(
    base: &str,
    token: &str,
    ctx: &FetchContext<'_>,
    redactor: &Redactor,
) -> Result<Observation, Failure> {
    let request = HttpRequest::get(remains_url(base))
        .header("Authorization", format!("Bearer {token}"))
        .header("User-Agent", USER_AGENT);

    let response = match ctx.http.execute(&request) {
        Ok(response) => response,
        Err(error) => return Err(unavailable(describe_http_error(&error, redactor))),
    };

    if !(200..300).contains(&response.status) {
        return Err(provider_failure(response.status, &response.body, redactor));
    }

    let parsed: RemainsResponse = match serde_json::from_slice(&response.body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return Err(unavailable(format!(
                "provider returned HTTP {} with malformed JSON",
                response.status
            )));
        }
    };

    // A provider status code that is not zero is the provider's own verdict, and it
    // outranks whatever else the body carries. Codes are read from public error-code
    // documentation, not from a capture: see the module note.
    if let Some(failure) = parsed.base_resp.as_ref().and_then(|r| r.failure(redactor)) {
        return Err(failure);
    }

    let RemainsResponse { data, root, .. } = parsed;
    let plan = data.unwrap_or(root);
    let Some(windows) = plan.windows else {
        return Err(unavailable(format!(
            "provider returned HTTP {} without a token-plan window list",
            response.status
        )));
    };

    Ok(normalise(plan.plan, windows))
}

fn unavailable(message: impl Into<String>) -> Failure {
    Failure {
        status: Status::Unavailable,
        message: message.into(),
    }
}

/// The failure of a refresh that outlived every attempt.
///
/// One attempt's failure is reported unchanged — that is the `base_url` case, and
/// inventing a wrapper around a single answer would only hide it. Two attempts are
/// merged: the message names both, so a user can see the fallback really happened,
/// and the status is the one that says most about the account, ranked by [`rank`].
fn combined_failure(attempts: Vec<(&str, Failure)>) -> Failure {
    if attempts.is_empty() {
        return unavailable("no minimax endpoint was attempted");
    }
    if attempts.len() == 1 {
        return attempts
            .into_iter()
            .next()
            .map(|(_, failure)| failure)
            .expect("one attempt");
    }

    let status = attempts
        .iter()
        .map(|(_, failure)| failure.status)
        .min_by_key(|status| rank(*status))
        .unwrap_or(Status::Unavailable);

    let detail = attempts
        .iter()
        .map(|(base, failure)| {
            format!(
                "{} ({}): {}",
                host_role(base),
                host_of(base),
                failure.message
            )
        })
        .collect::<Vec<_>>()
        .join("; ");

    Failure {
        status,
        message: truncate(
            &format!("both minimax endpoints failed — {detail}"),
            MAX_ERROR_CHARS,
        ),
    }
}

/// How much a status says about the account, for choosing one out of several attempts.
///
/// A rate limit is a definite answer — some host accepted the request and asked for
/// patience. A host that never answered (5xx, a transport error) cannot judge the
/// key, so its `unavailable` must not be masked by another host's rejection. A
/// rejection therefore stands only when no attempt failed to answer.
fn rank(status: Status) -> u8 {
    match status {
        Status::RateLimited => 0,
        Status::Unavailable => 1,
        Status::Unauthenticated => 2,
        Status::Misconfigured | Status::Ok => 3,
    }
}

/// The name a person uses for a host in a diagnostic.
fn host_role(base: &str) -> &'static str {
    match base.trim_end_matches('/') {
        INTERNATIONAL_BASE_URL => "international",
        DOMESTIC_BASE_URL => "domestic",
        _ => "configured host",
    }
}

/// The host of a base URL, for a message a person has to read.
fn host_of(base: &str) -> &str {
    let after_scheme = base.split_once("://").map_or(base, |(_, rest)| rest);
    after_scheme
        .split('/')
        .next()
        .unwrap_or(after_scheme)
        .split(':')
        .next()
        .unwrap_or("")
}

/// The parsed numeric value of a JSON scalar, or `None` when it is not a number.
///
/// A string is read as a number because providers send values that way; a non-finite
/// result is unknown, never a value.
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

fn lenient_integer<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(whole_value).and_then(|number| {
        (number >= i64::MIN as f64 && number <= i64::MAX as f64).then_some(number as i64)
    }))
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

/// A moment as epoch seconds: a number, a numeric string, or an ISO 8601 string.
///
/// The unit is seconds. A provider that sends milliseconds would put the reset
/// thousands of years away, which is why the live smoke has to confirm the unit
/// before this parser is trusted.
fn lenient_epoch<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value.as_ref() {
        Some(serde_json::Value::String(text)) => {
            let whole = whole_value(&serde_json::Value::String(text.clone()));
            match whole {
                Some(number) if number >= i64::MIN as f64 && number <= i64::MAX as f64 => {
                    Some(number as i64)
                }
                _ => text.parse::<Timestamp>().ok().map(|time| time.as_second()),
            }
        }
        other => other.and_then(whole_value).and_then(|number| {
            (number >= i64::MIN as f64 && number <= i64::MAX as f64).then_some(number as i64)
        }),
    })
}

/// The body both hosts answer with: the provider envelope, plus the same window list
/// flattened out so a body that skips the `data` wrapper is still read.
#[derive(Debug, Default, Deserialize)]
struct RemainsResponse {
    base_resp: Option<BaseResp>,
    data: Option<PlanData>,
    #[serde(flatten)]
    root: PlanData,
}

/// The provider's own status. Code `0` means the body is an answer, not an error.
#[derive(Debug, Default, Deserialize)]
struct BaseResp {
    #[serde(default, deserialize_with = "lenient_integer")]
    status_code: Option<i64>,
    status_msg: Option<String>,
}

impl BaseResp {
    /// The failure a non-zero provider code means, or `None` for the success code.
    ///
    /// `1004` and `1013` are the two codes public error-code documentation describes
    /// as an authentication and a throttling answer; every other code is reported as
    /// the provider being unavailable, because this adapter has no evidence for a
    /// finer reading.
    fn failure(&self, redactor: &Redactor) -> Option<Failure> {
        let code = self.status_code.filter(|code| *code != 0)?;
        let status = match code {
            1004 => Status::Unauthenticated,
            1013 => Status::RateLimited,
            _ => Status::Unavailable,
        };

        let mut message = match status {
            Status::Unauthenticated => format!("provider rejected the API key (code {code})"),
            Status::RateLimited => format!("provider rate limited the request (code {code})"),
            _ => format!("provider reported an error (code {code})"),
        };
        let detail = self
            .status_msg
            .as_deref()
            .map(|message| truncate(&redactor.redact(message.trim()), SNIPPET_CHARS))
            .unwrap_or_default();
        if !detail.is_empty() {
            message.push_str(": ");
            message.push_str(&detail);
        }

        Some(Failure {
            status,
            message: truncate(&message, MAX_ERROR_CHARS),
        })
    }
}

/// The plan's own description: its name and its windows.
#[derive(Debug, Default, Deserialize)]
struct PlanData {
    #[serde(default, alias = "plan_name", alias = "current_plan")]
    plan: Option<String>,
    /// `None` when the body carries no list at all, which is not the same as a list
    /// whose every entry was skipped: the first is a body this adapter cannot read,
    /// the second is a plan that reports nothing right now.
    #[serde(default, alias = "limits")]
    windows: Option<Vec<WindowPayload>>,
}

#[derive(Debug, Default, Clone, Deserialize)]
struct WindowPayload {
    /// The provider's own window key, such as `interval` or `weekly`.
    #[serde(default, alias = "type", alias = "key")]
    window: Option<String>,
    #[serde(default, alias = "label", alias = "display_name")]
    name: Option<String>,
    #[serde(
        default,
        deserialize_with = "lenient_seconds",
        alias = "duration",
        alias = "window_secs"
    )]
    duration_secs: Option<u64>,
    #[serde(default, deserialize_with = "lenient_number")]
    used: Option<f64>,
    #[serde(default, deserialize_with = "lenient_number", alias = "total")]
    limit: Option<f64>,
    #[serde(default, deserialize_with = "lenient_number")]
    remaining: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lenient_number",
        alias = "usage_percent",
        alias = "percent"
    )]
    used_percent: Option<f64>,
    #[serde(
        default,
        deserialize_with = "lenient_epoch",
        alias = "resets_at",
        alias = "reset_time"
    )]
    reset_at: Option<i64>,
    #[serde(default, deserialize_with = "lenient_integer")]
    status: Option<i64>,
    #[serde(default, alias = "is_primary")]
    primary: Option<bool>,
    starts_at: Option<String>,
    expires_at: Option<String>,
}

impl WindowPayload {
    /// Whether the provider says this window does not apply to the account's plan.
    ///
    /// An absent status is *not* this: unknown is rendered, and only an explicit `3`
    /// removes a window.
    fn not_applicable(&self) -> bool {
        self.status == Some(STATUS_NOT_APPLICABLE)
    }
}

fn normalise(plan: Option<String>, payloads: Vec<WindowPayload>) -> Observation {
    let mut used_ids = HashSet::new();
    let mut windows: Vec<Window> = payloads
        .into_iter()
        .filter(|payload| !payload.not_applicable())
        .map(|payload| build_window(payload, &mut used_ids))
        .collect();

    assign_primary(&mut windows);

    Observation {
        plan: plan.filter(|plan| !plan.trim().is_empty()),
        windows,
        ..Observation::default()
    }
}

fn build_window(payload: WindowPayload, used_ids: &mut HashSet<String>) -> Window {
    // The provider's key is the id (C2), normalised to the same lower-kebab shape as
    // every other id. Without a key the window's own length names it.
    let key = payload
        .window
        .as_deref()
        .map(slug)
        .filter(|key| !key.is_empty());
    let duration_secs = payload
        .duration_secs
        .or_else(|| payload.window.as_deref().and_then(known_duration));

    let base_id = window_id(key.as_deref(), duration_secs, payload.name.as_deref());
    let name = window_name(payload.name.as_deref(), &base_id);
    let id = dedupe_id(base_id, used_ids);

    let starts_at = payload.starts_at.as_deref().and_then(parse_timestamp);
    let expires_at = payload.expires_at.as_deref().and_then(parse_timestamp);
    let resets_at = payload.reset_at.and_then(timestamp_from_epoch);

    let (used_percent, remaining_percent) =
        percentages(payload.used_percent, payload.used, payload.limit);

    Window {
        id,
        name,
        primary: payload.primary.unwrap_or(false),
        kind: window_kind(starts_at, expires_at),
        duration_secs,
        anchor: None,
        starts_at,
        resets_at,
        expires_at,
        // The plan's counters are counts of something the provider does not name, so
        // the unit stays unknown rather than being guessed as tokens.
        used: unknown_unit(payload.used),
        limit: unknown_unit(payload.limit),
        // A remaining count the provider did not send is not derived: a subtraction
        // would be our arithmetic, not their number.
        remaining: unknown_unit(payload.remaining),
        used_percent,
        remaining_percent,
    }
}

/// The window's length, from the provider's own key for a window this adapter knows.
///
/// Only the two windows a coding plan reports are recognised. Anything else keeps
/// the duration the response sent, which may be none — deriving a length from a name
/// would be a guess.
fn known_duration(key: &str) -> Option<u64> {
    let normalised: String = key
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .flat_map(char::to_lowercase)
        .collect();

    match normalised.as_str() {
        "interval" | "5h" | "5hour" | "5hours" => Some(FIVE_HOUR_SECS),
        "weekly" | "week" | "7d" | "7day" | "7days" => Some(WEEK_SECS),
        _ => None,
    }
}

/// Marks exactly one window as primary.
///
/// The provider's flag wins. Without one, the shortest window is primary: on a plan
/// that reports both an interval and a week, the interval is what runs out first.
/// The first window stands in when no length is known.
fn assign_primary(windows: &mut [Window]) {
    if let Some(index) = windows.iter().position(|window| window.primary) {
        for (position, window) in windows.iter_mut().enumerate() {
            window.primary = position == index;
        }
        return;
    }

    let shortest = windows
        .iter()
        .enumerate()
        .filter_map(|(index, window)| window.duration_secs.map(|secs| (secs, index)))
        .min();

    let index = match shortest {
        Some((_, index)) => Some(index),
        None => (!windows.is_empty()).then_some(0),
    };
    if let Some(index) = index {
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

fn parse_timestamp(text: &str) -> Option<Timestamp> {
    text.parse().ok()
}

fn describe_http_error(error: &crate::http::HttpError, redactor: &Redactor) -> String {
    truncate(&redactor.redact(&error.to_string()), SNIPPET_CHARS)
}

/// What a non-2xx answer means, and the short redacted snippet that explains it.
///
/// A 401 or a 403 is the key's fault — a domestic key on the international host is
/// exactly that — and is worth falling back for. A 429 is the provider asking us to
/// slow down. Everything else, including 5xx, is the host being unavailable.
/// `Retry-After` is deliberately not read: retry timing belongs to the coordination
/// layer, and a header must never become data.
fn provider_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let kind = if status == 401 || status == 403 {
        Status::Unauthenticated
    } else if status == 429 {
        Status::RateLimited
    } else {
        Status::Unavailable
    };

    let text = String::from_utf8_lossy(body);
    let snippet = truncate(&redactor.redact(&text), SNIPPET_CHARS);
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
    use super::{
        DOMESTIC_BASE_URL, FIVE_HOUR_SECS, INTERNATIONAL_BASE_URL, WEEK_SECS, assign_primary,
        base_urls, host_of, host_role, known_duration, limits, remains_url,
    };
    use quorgi_core::config::ProviderConfig;
    use quorgi_core::domain::{
        Account, AccountId, CredentialKind, CredentialRef, ProviderId, Window,
    };
    use toml_edit::Table;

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

    fn account(options: Table) -> Account {
        Account {
            id: AccountId::new("minimax-work"),
            provider: ProviderId::new("minimax"),
            label: "minimax-work".to_string(),
            credential: CredentialRef {
                kind: CredentialKind::Env,
                name: Some("MINIMAX_API_KEY".to_string()),
            },
            options,
            enabled: true,
        }
    }

    #[test]
    fn the_two_hosts_are_tried_in_order_when_none_is_configured() {
        let configured = account(Table::new());
        let bases = base_urls(&configured);

        assert_eq!(bases, vec![INTERNATIONAL_BASE_URL, DOMESTIC_BASE_URL]);
    }

    #[test]
    fn a_configured_host_is_the_only_one_tried() {
        let mut options = Table::new();
        options.insert("base_url", toml_edit::value("https://minimax.example.com/"));

        assert_eq!(
            base_urls(&account(options)),
            vec!["https://minimax.example.com/"]
        );
    }

    #[test]
    fn an_empty_configured_host_is_ignored() {
        let mut options = Table::new();
        options.insert("base_url", toml_edit::value("   "));

        assert_eq!(base_urls(&account(options)).len(), 2);
    }

    #[test]
    fn the_path_is_appended_once() {
        assert_eq!(
            remains_url("https://api.minimax.io"),
            "https://api.minimax.io/v1/token_plan/remains"
        );
        assert_eq!(
            remains_url("https://api.minimaxi.com//"),
            "https://api.minimaxi.com/v1/token_plan/remains"
        );
    }

    #[test]
    fn a_host_is_named_by_its_role_and_its_name() {
        assert_eq!(host_role(INTERNATIONAL_BASE_URL), "international");
        assert_eq!(host_role(DOMESTIC_BASE_URL), "domestic");
        assert_eq!(host_role("https://relay.example.com"), "configured host");
        assert_eq!(host_of("https://api.minimax.io/v1/x"), "api.minimax.io");
        assert_eq!(host_of("http://127.0.0.1:8080"), "127.0.0.1");
    }

    #[test]
    fn the_plans_two_windows_have_their_documented_lengths() {
        assert_eq!(known_duration("interval"), Some(FIVE_HOUR_SECS));
        assert_eq!(known_duration("5H"), Some(FIVE_HOUR_SECS));
        assert_eq!(known_duration("weekly"), Some(WEEK_SECS));
        assert_eq!(known_duration("7d"), Some(WEEK_SECS));
        assert_eq!(known_duration("monthly"), None);
    }

    fn window(duration_secs: Option<u64>) -> Window {
        Window {
            id: "w".to_string(),
            name: "w".to_string(),
            primary: false,
            kind: quorgi_core::domain::WindowKind::Recurring,
            duration_secs,
            anchor: None,
            starts_at: None,
            resets_at: None,
            expires_at: None,
            used: None,
            limit: None,
            remaining: None,
            used_percent: None,
            remaining_percent: None,
        }
    }

    #[test]
    fn the_shortest_window_is_primary_when_the_provider_names_none() {
        let mut windows = vec![window(Some(WEEK_SECS)), window(Some(FIVE_HOUR_SECS))];

        assign_primary(&mut windows);

        assert!(!windows[0].primary);
        assert!(windows[1].primary);
    }

    #[test]
    fn a_provider_flag_beats_the_shortest_window() {
        let mut flagged = window(Some(WEEK_SECS));
        flagged.primary = true;
        let mut windows = vec![window(Some(FIVE_HOUR_SECS)), flagged];

        assign_primary(&mut windows);

        assert!(!windows[0].primary);
        assert!(windows[1].primary);
    }

    #[test]
    fn exactly_one_window_stays_primary() {
        let mut first = window(Some(WEEK_SECS));
        first.primary = true;
        let mut second = window(Some(FIVE_HOUR_SECS));
        second.primary = true;
        let mut windows = vec![first, second];

        assign_primary(&mut windows);

        assert_eq!(
            windows.iter().filter(|window| window.primary).count(),
            1,
            "one account has one primary window"
        );
        assert!(windows[0].primary);
    }

    #[test]
    fn a_single_unknown_length_window_is_still_primary() {
        let mut windows = vec![window(None)];

        assign_primary(&mut windows);

        assert!(windows[0].primary);
    }
}
