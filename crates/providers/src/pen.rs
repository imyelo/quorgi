//! The pen.dev adapter: every metered allowance in one call, the plan in a second.
//!
//! pen.dev — the local-first design tool that used to be pencil.dev — meters a few
//! things per billing period: days spent designing with an agent, image and SVG
//! generations, parallel agents, and a credit for its hosted models. One endpoint
//! reports all of them together with the period they belong to.
//!
//! # The credential
//!
//! The desktop app writes `~/.pencil/session-desktop.json`, which holds `email`, `token`
//! and `lastOnlineAt`. The CLI documents `pen login` writing `~/.pencil/session-cli.json`
//! instead; no CLI login exists on this machine, so that file's field names are
//! unverified, and both are read through a shape that accepts either spelling of the
//! token. The token is an opaque JWE (`{"alg":"dir","enc":"A256GCM"}`), not a JWT: it
//! carries no readable expiry, and no refresh token sits beside it. When it stops being
//! accepted the endpoint answers 401 and a person signs in again. quorgi only reads the
//! file (ADR-0001); the provider's own field name, `token`, is why core reads it.
//!
//! # The wire
//!
//! ```text
//! GET https://api.pen.dev/usage/summary
//! Authorization: Bearer <token>
//! ```
//!
//! The path is worth writing down. The app's own client is declared as
//! `/api/usage/summary` and strips the `/api` prefix whenever the host starts with
//! `api.`, so what reaches `api.pen.dev` is `/usage/summary`; the `/api/...` form
//! answers 404. That stripping rule comes from the client bundled in `Pen.app`, not
//! from a document — as does the plan endpoint and the `percentage` flag below. The
//! captures prove what the two bodies show and nothing more.
//!
//! The body carries the period, its reset moment, and one entry per metered feature:
//! `key`, `name`, `unit`, `used`, `limit`, `remaining`, `binary`. `limit` and
//! `remaining` are a number or the string `"unlimited"`.
//!
//! A second call names the plan, which the usage summary does not:
//!
//! ```text
//! POST https://api.pen.dev/public/upgrade-options   body: {}
//! → { "planName": "Sample", "hasSubscription": true, "renewsAt": …, "cancelsAt": … }
//! ```
//!
//! # What becomes a window
//!
//! One window per keyed feature that states a numeric limit. `binary` features are
//! availability gates, not allowances, and are dropped — a disabled one arrives as
//! `binary: true, limit: 0`, which would otherwise read as `0/0`. `parallel_agents` is a
//! capability cap that is never consumed, so it is dropped by key rather than shown as
//! `3 left`. A feature with no key is dropped too: the provider keys everything it
//! meters, and an id derived from a marketing name would not survive a rename. A feature whose limit is `"unlimited"` is dropped too — on Pro the agent
//! days and the hosted-model access read that way, and there is no number to report.
//! On the free plan the same key states `5`, so the row appears exactly where a person
//! can run out.
//!
//! The provider's own `name` is a sentence ("Max Number of Image Generations"), which
//! is longer than the ledger's window column; the three keys this build knows get a
//! short word, and a key it does not know keeps the provider's name rather than an
//! invented one.
//!
//! `unit` goes through the shared label reader, so `USD` becomes money and
//! `generations` or `days` stay `unknown` — quorgi has no unit for either, and naming
//! one would be a guess. Percentages are derived from used and limit: the `percentage`
//! field in the body is a boolean saying the feature *is* expressed as a percentage,
//! not a percentage.
//!
//! Every window recurs: `resets_at` is the body's `resetsAt`, and its duration is the
//! billing period the body states. No window is marked primary — they all share one
//! period, so the coordinator's fallback picks one (C30).
//!
//! The USD credit is a window and not a balance: it refills each period and buys
//! hosted-model calls, which is a budget rather than money the account holds. Nothing
//! here reports a balance, and `unlimited` stays false — a feature without a bound is
//! not an account without one.
//!
//! # Failures
//!
//! Only 401 was observed: `{"message":"Unauthorized"}`, for a missing and for an invalid
//! token alike. That is `unauthenticated`; 429 is `rate_limited`; everything else —
//! 5xx, a transport error, a malformed success body, a body with no feature list — is
//! `unavailable`. 403 is left ungrouped because this provider never said the two mean
//! the same thing. A failed plan call costs the plan name and nothing else: the usage
//! numbers are the observation, and losing them to a cosmetic second request would be
//! the wrong trade.
//!
//! # Confidence in the shape
//!
//! `tests/fixtures/recorded/pen-2026-11-23/` holds three bodies captured from this
//! machine on 2026-11-23: the usage summary of a Pro account, its upgrade options, and
//! a 401. The free-plan shape is written in the test rather than the directory, because
//! it is taken from the published plan limits rather than from an account here.
//!
//! The route is undocumented, and the provider's terms do not bless reading it (ADR-0013).
//! The rule that follows is not "retry harder": if it answers 401 or 404, the provider is
//! finished, and it is not rescued by driving a browser session.

use std::collections::HashSet;

use jiff::Timestamp;
use serde::Deserialize;

use quorgi_core::domain::{Account, Amount, Failure, Observation, Unit, Window, WindowKind};
use quorgi_core::normalise::{dedupe_id, percentages, unit_from_label, window_name};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::common::{
    MAX_ERROR_CHARS, base_url_or, classify_status, describe_http_error, endpoint_url,
    failure_with_snippet, lenient_bool, lenient_number, lenient_text, parse_timestamp,
    refusal_message, status_location, unavailable,
};
use crate::http::{HttpRequest, USER_AGENT};

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "pen";

/// The host every session token is answered at.
pub const DEFAULT_BASE_URL: &str = "https://api.pen.dev";

/// The one call that returns every metered feature.
const USAGE_PATH: &str = "/usage/summary";

/// The second call, which names the plan.
const UPGRADE_PATH: &str = "/public/upgrade-options";

/// One refresh per five minutes at most.
///
/// Two reasons, and only the second is about the data. The counts move on a generation
/// or an agent day, so a faster floor would mostly re-read the same numbers; and this
/// route is undocumented, so it is not worth polling harder than a prepaid balance.
/// Five minutes still lets an explicit refresh show a finished image promptly, and
/// bounds the worst case at two requests per account per five minutes.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 300;

/// Data older than thirty minutes is reported as stale.
///
/// Six times the interval floor: an allowance that changes only when a person draws
/// something reads as current for half an hour. The ttl gates implicit refreshes only.
pub const DEFAULT_TTL_SECS: u64 = 1_800;

/// The `options` keys this adapter reads.
pub const OPTIONS: &[&str] = &["base_url"];

/// The endpoint paths this adapter asks at, on any configured host.
pub const ENDPOINT_PATHS: &[&str] = &[USAGE_PATH, UPGRADE_PATH];

/// One refusal's quoted body. Short on purpose: the failure message is 200 characters.
const SNIPPET_CHARS: usize = 120;

/// What a refusal blames: the token is the only credential this provider takes.
const SUBJECT: &str = "the session token";

/// Features that are caps rather than allowances. `parallel_agents` states a number,
/// but nothing spends it down, so a window would claim a quota that never moves.
const CAPABILITIES: &[&str] = &["parallel_agents"];

/// Fetches and normalises one account: the features, the plan, or the failure that
/// explains why neither arrived.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    // pen.dev takes a device session token. Core deliberately does not decide that: the
    // adapter that needs one says so before it asks anything.
    let Some(token) = ctx.credential.access_token.as_deref() else {
        return Err(Failure::misconfigured(
            "the pen provider needs a credential, and this account declares none",
        ));
    };

    let redactor = Redactor::new().with_secret(token.to_owned());
    let base = base_url_or(account, DEFAULT_BASE_URL);

    let request = HttpRequest::get(endpoint_url(&base, USAGE_PATH))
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

    let parsed: UsageResponse = match serde_json::from_slice(&response.body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return Err(unavailable(format!(
                "provider returned HTTP {} with malformed JSON",
                response.status
            )));
        }
    };

    let Some(entries) = parsed.features.as_deref() else {
        return Err(unavailable(format!(
            "provider returned HTTP {} without a feature list",
            response.status
        )));
    };

    let features: Vec<Feature> = entries
        .iter()
        .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
        .collect();

    let resets_at = parsed.resets_at.as_deref().and_then(parse_timestamp);
    let duration_secs = period_secs(parsed.period_start.as_deref(), parsed.period_end.as_deref());

    let mut used_ids = HashSet::new();
    let windows = features
        .iter()
        .filter_map(|feature| window_of(feature, resets_at, duration_secs, &mut used_ids))
        .collect();

    Ok(Observation {
        // A second call, tolerated as absent: the plan is a label on the ledger, and the
        // numbers above are the answer whether or not the label arrives.
        plan: plan_name(&base, token, ctx),
        windows,
        // pen.dev holds no prepaid money. The USD credit is a per-period budget, so it is
        // one of the windows above.
        balances: Vec::new(),
        // Every plan meters something; a feature without a bound is not a free account.
        unlimited: false,
        reset_cards: None,
        // The body states the billing period, not when it was observed.
        source_time: None,
    })
}

/// One feature as one window, or `None` when the feature is not an allowance.
///
/// The guards are the module note's: a `binary` feature, a capability, a feature with no
/// numeric limit. An absent limit is not a zero and `"unlimited"` is not a bound, so
/// neither becomes a figure.
fn window_of(
    feature: &Feature,
    resets_at: Option<Timestamp>,
    duration_secs: Option<u64>,
    used_ids: &mut HashSet<String>,
) -> Option<Window> {
    if feature.binary.unwrap_or(false) {
        return None;
    }

    let key = feature
        .key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())?;
    if CAPABILITIES.contains(&key) {
        return None;
    }

    let limit = feature.limit?;
    let name = short_name(key)
        .map(str::to_string)
        .or_else(|| {
            feature
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| key.to_string());
    let unit = feature
        .unit
        .as_deref()
        .map(unit_from_label)
        .unwrap_or(Unit::Unknown);

    // The provider's percentage field is a flag, not a value, so the split comes from
    // used and limit — and only from a positive limit.
    let (used_percent, remaining_percent) = percentages(None, feature.used, Some(limit));

    Some(Window {
        // The provider's key is the stable id, as it is for every other adapter; only a
        // collision within one answer makes it unique.
        id: dedupe_id(key.to_string(), used_ids),
        name: window_name(Some(&name), key),
        // No window is marked: the coordinator promotes one when every adapter declines
        // (C30), and every window here shares the same billing period.
        primary: false,
        kind: WindowKind::Recurring,
        duration_secs,
        anchor: None,
        starts_at: None,
        resets_at,
        expires_at: None,
        used: feature.used.map(|value| amount(value, &unit)),
        limit: Some(amount(limit, &unit)),
        remaining: feature.remaining.map(|value| amount(value, &unit)),
        used_percent,
        remaining_percent,
    })
}

/// The short word the ledger's window column has room for, for the keys this build
/// knows. The provider's own names are sentences; an unknown key keeps its own name.
fn short_name(key: &str) -> Option<&'static str> {
    match key {
        "image_generations" => Some("images"),
        "mcp_usage_days" => Some("agent days"),
        "pen_inference_budget_usd" => Some("inference"),
        _ => None,
    }
}

fn amount(value: f64, unit: &Unit) -> Amount {
    Amount {
        value,
        unit: unit.clone(),
    }
}

/// The billed period in seconds, when the body states both of its ends.
///
/// A missing or unreadable end leaves the duration absent rather than guessed, and a
/// period that does not move forward is not a duration at all.
fn period_secs(start: Option<&str>, end: Option<&str>) -> Option<u64> {
    let start = parse_timestamp(start?)?;
    let end = parse_timestamp(end?)?;
    u64::try_from(end.as_second() - start.as_second())
        .ok()
        .filter(|secs| *secs > 0)
}

/// The plan the account is on, or `None` when the second call did not answer.
///
/// A device-authenticated, read-only call with an empty body. Every failure here is
/// silent by design: the plan decorates the numbers, and a decoration that did not
/// arrive must not replace them with a failure.
fn plan_name(base: &str, token: &str, ctx: &FetchContext<'_>) -> Option<String> {
    let request = HttpRequest::post(endpoint_url(base, UPGRADE_PATH), "{}")
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT);

    let response = ctx.http.execute(&request).ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }

    let parsed: UpgradeResponse = serde_json::from_slice(&response.body).ok()?;
    parsed
        .plan_name
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

/// What a non-2xx answer means, and the short redacted snippet that explains it.
///
/// The provider's own sentence is the part a person can act on. A body that is not the
/// error envelope still gets quoted, because a bare status rarely says what a gateway
/// refused.
fn provider_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let kind = classify_status(status, false);
    let message = refusal_message(kind, SUBJECT, &status_location(status, None));

    let detail = serde_json::from_slice::<ErrorEnvelope>(body)
        .ok()
        .and_then(|envelope| envelope.message)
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

/// The usage answer: the period, its reset moment, and one entry per metered feature.
#[derive(Debug, Default, Deserialize)]
struct UsageResponse {
    #[serde(default, rename = "periodStart", deserialize_with = "lenient_text")]
    period_start: Option<String>,
    #[serde(default, rename = "periodEnd", deserialize_with = "lenient_text")]
    period_end: Option<String>,
    #[serde(default, rename = "resetsAt", deserialize_with = "lenient_text")]
    resets_at: Option<String>,
    /// `None` when the body carries no list at all, which is not the same as an empty
    /// one: the first is a body this adapter cannot read, the second is an account that
    /// reports no metered features right now. Entries are read one at a time, so a
    /// feature this adapter cannot parse costs that entry rather than the answer.
    #[serde(default)]
    features: Option<Vec<serde_json::Value>>,
}

/// One metered feature, as the provider states it.
#[derive(Debug, Default, Deserialize)]
struct Feature {
    #[serde(default, deserialize_with = "lenient_text")]
    key: Option<String>,
    #[serde(default, deserialize_with = "lenient_text")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lenient_text")]
    unit: Option<String>,
    /// True for a feature that is on or off rather than counted.
    #[serde(default, deserialize_with = "lenient_bool")]
    binary: Option<bool>,
    #[serde(default, deserialize_with = "lenient_number")]
    used: Option<f64>,
    /// A number, a numeric string, or `"unlimited"`. The last two spellings are two ways
    /// of saying there is no bound, so both read as absent — and the shared lenient
    /// reader is what makes a fourth spelling cost this field rather than the body.
    #[serde(default, deserialize_with = "lenient_number")]
    limit: Option<f64>,
    #[serde(default, deserialize_with = "lenient_number")]
    remaining: Option<f64>,
}

/// The plan answer. Only the name is read: renewal dates and billing flags describe a
/// subscription quorgi does not manage.
#[derive(Debug, Default, Deserialize)]
struct UpgradeResponse {
    #[serde(default, rename = "planName", deserialize_with = "lenient_text")]
    plan_name: Option<String>,
}

/// The provider's refusal envelope: `{"message":"Unauthorized"}`.
#[derive(Debug, Default, Deserialize)]
struct ErrorEnvelope {
    #[serde(default, deserialize_with = "lenient_text")]
    message: Option<String>,
}
