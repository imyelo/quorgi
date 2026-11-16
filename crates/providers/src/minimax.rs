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
//! `base_url` names a host, such as `https://api.minimaxi.com`, and the adapter adds
//! the endpoint path. A value that already carries that path is accepted as well: the
//! join recognises it instead of doubling it.
//!
//! # The measured shape
//!
//! `tests/fixtures/recorded/minimax-2026-11-14/remains.json` is a real answer,
//! recorded from the domestic host on 2026-11-14. It contradicts the shape this
//! adapter was first written against, and the capture wins:
//!
//! - the body is flat: `base_resp` and a `model_remains` array at the root. There is no
//!   `data` wrapper and no plan name;
//! - `model_remains` holds one object per model — `general`, `video` on the captured
//!   account — and each object carries its own interval and weekly numbers. It is not
//!   one list of windows for the whole plan;
//! - the percentages arrive directly as `current_interval_remaining_percent` and
//!   `current_weekly_remaining_percent`, so the used share is `100 − remaining`. The
//!   `*_total_count` and `*_usage_count` fields were all zero on the capture and are
//!   deliberately not read: a share derived from them would have said 0% used for a
//!   5-hour window whose remaining share was 0%;
//! - the reset moments are `end_time` and `weekly_end_time`, in **milliseconds** since
//!   the epoch. Reading them as seconds would place each reset some 55,000 years away;
//! - `status` arrives as a small integer. `3` means "this window does not apply to
//!   this plan"; the captured `general` row used `1` and `2` for windows that do apply.
//!
//! # The windows
//!
//! Each model produces its own windows, and two models are never merged: `general` and
//! `video` are separate allowances, so one model running out says nothing about the
//! other. A window is identified by its model and its span — `general-interval`,
//! `general-weekly` — and named for a person reading a table — `general · 5h`,
//! `general · 7d`. The five-hour and weekly lengths are the plan's; no window is marked
//! primary here, and the coordinator promotes the shortest one (C30).
//!
//! A window whose status is `3` is dropped — not an error, not a zero, no window at
//! all. An absent status is unknown rather than not applicable, and unknown is
//! rendered.
//!
//! # Credits
//!
//! MiniMax shows a credit balance in its console, and this endpoint does not carry
//! one for this account: the 2026-11-14 capture is `base_resp` plus `model_remains`,
//! and nothing else. Its own `mmx` CLI has no credit call for a plan key either, so
//! there is no endpoint to ask.
//!
//! What this adapter can do is read a credit count when a body happens to carry one:
//! [`CREDIT_FIELDS`] is tried at the root and under `data`, and a number found there
//! becomes one [`Balance`] measured in [`Unit::Credits`]. A body without the field
//! yields no balance, never a zero — "not reported" and "none left" are different
//! facts. The field name is unverified against a live account; a wrong guess costs one
//! absent balance, never the windows beside it.
//!
//! The `current_*_total_count` and `current_*_usage_count` fields are **not** credits:
//! they are request counts on the older prompt-metered plans, and they are all zero on
//! this one while its percentages move.
//!
//! # Provider errors
//!
//! A non-zero `base_resp.status_code` is the provider's own verdict and outranks
//! whatever else the body carries. The wording names the code first, because the code
//! is the part that can be looked up: `1004` is read as an authentication failure and
//! `1013` as throttling, from the provider's published error list. The capture itself
//! carried only `0`, so any other code stays `unavailable` until a capture says
//! otherwise.
//!
//! The adapter only fetches and normalises. It is handed a credential core already
//! resolved ([`quorgi_core::credential`]) and keeps no memory of an earlier
//! snapshot: merging cached values is the coordinator's job.

use std::collections::HashSet;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer};

use quorgi_core::domain::{
    Account, Balance, Failure, Observation, Status, Unit, Window, WindowKind,
};
use quorgi_core::normalise::{dedupe_id, percentages, slug};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::common::{
    base_url_override, classify_status, describe_http_error, endpoint_url, failure_with_snippet,
    integer_value, lenient_integer, lenient_number, lenient_text, number_value, redacted_snippet,
    refusal_message, status_location, timestamp_from_milliseconds, truncate, unavailable,
};
use crate::http::{HttpRequest, USER_AGENT};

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

/// The `options` keys this adapter reads.
pub const OPTIONS: &[&str] = &["base_url"];

/// The endpoint path this adapter asks at, on either host.
pub const ENDPOINT_PATHS: &[&str] = &[REMAINS_PATH];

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
/// The id stem for a model row that does not name itself, so its windows stay named.
const DEFAULT_MODEL_ID: &str = "model";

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

/// The hosts to try, in order: the account's own when it named one, else international
/// then domestic. A named host is tried alone — the fallback is for callers who let
/// this adapter choose.
fn base_urls(account: &Account) -> Vec<&str> {
    match base_url_override(account) {
        Some(base) => vec![base],
        None => vec![INTERNATIONAL_BASE_URL, DOMESTIC_BASE_URL],
    }
}

/// One attempt against one host: data, or the failure that host answered with.
fn refresh_from(
    base: &str,
    token: &str,
    ctx: &FetchContext<'_>,
    redactor: &Redactor,
) -> Result<Observation, Failure> {
    let request = HttpRequest::get(endpoint_url(base, REMAINS_PATH))
        .header("Authorization", format!("Bearer {token}"))
        .header("User-Agent", USER_AGENT);

    let response = match ctx.http.execute(&request) {
        Ok(response) => response,
        Err(error) => {
            return Err(unavailable(describe_http_error(
                &error,
                redactor,
                SNIPPET_CHARS,
            )));
        }
    };

    if !(200..300).contains(&response.status) {
        return Err(provider_failure(response.status, &response.body, redactor));
    }

    // The body is read twice: once as a value, so the credit count can be found
    // wherever it sits, and once as the typed shape the windows come from. Both read
    // the same bytes, so neither can disagree with the other.
    let body: serde_json::Value = match serde_json::from_slice(&response.body) {
        Ok(body) => body,
        Err(_) => {
            return Err(unavailable(format!(
                "provider returned HTTP {} with malformed JSON",
                response.status
            )));
        }
    };
    let credits = credits_of(&body);
    let parsed: RemainsResponse = match serde_json::from_value(body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return Err(unavailable(format!(
                "provider returned HTTP {} with malformed JSON",
                response.status
            )));
        }
    };

    if let Some(failure) = parsed.base_resp.as_ref().and_then(|r| r.failure(redactor)) {
        return Err(failure);
    }

    let Some(models) = parsed.model_remains else {
        return Err(unavailable(format!(
            "provider returned HTTP {} without a token-plan window list",
            response.status
        )));
    };

    Ok(normalise(models, credits))
}

/// The field names a credit count has been seen under, in the order they are tried.
///
/// `points_balance` is the one a real implementation reads (`steipete/CodexBar`'s
/// MiniMax provider labels it "MiniMax points balance"); the rest are aliases that
/// provider accepts beside it. None of them appears in this account's capture, and no
/// MiniMax documentation names the field, so they are tried and never required.
const CREDIT_FIELDS: &[&str] = &[
    "points_balance",
    "point_balance",
    "credits_balance",
    "credit_balance",
];

/// The account's credit count, when the body carries one.
///
/// The capture of this account (2026-11-14) has no such field: MiniMax shows credits
/// in its console, and its own `mmx` CLI has no credit call for a plan key. A body
/// that carries none therefore yields no balance — never a zero, which would claim the
/// account had spent everything it never had.
fn credits_of(body: &serde_json::Value) -> Option<f64> {
    let wrapped = body.get("data");
    // The field sits at the root of the capture's flat body; a wrapped body is tried
    // too because the provider has answered both ways on its own endpoints.
    [Some(body), wrapped]
        .into_iter()
        .flatten()
        .find_map(|scope| {
            CREDIT_FIELDS
                .iter()
                .find_map(|name| scope.get(*name).and_then(number_value))
        })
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

/// A moment as an instant, from milliseconds since the epoch.
///
/// The unit is measured, not assumed: the capture's `end_time` is `1794657600000`,
/// which is 2026-11-14T12:00:00Z. A non-positive or out-of-range value stays absent.
fn lenient_millisecond_epoch<'de, D>(deserializer: D) -> Result<Option<Timestamp>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value
        .as_ref()
        .and_then(integer_value)
        .and_then(timestamp_from_milliseconds))
}

/// The body both hosts answer with: the provider envelope and one row per model.
#[derive(Debug, Default, Deserialize)]
struct RemainsResponse {
    base_resp: Option<BaseResp>,
    /// `None` when the body carries no rows at all, which is not the same as rows whose
    /// every window was skipped: the first is a body this adapter cannot read, the
    /// second is an account that reports nothing right now.
    #[serde(default)]
    model_remains: Option<Vec<ModelRemains>>,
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
    /// finer reading. The wording names the code first, since that is what a user can
    /// look up.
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
            .map(|message| redacted_snippet(message.trim(), redactor, SNIPPET_CHARS))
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

/// One model's allowance: its name, its two reset moments, and both windows' state.
///
/// The counts are not fields here on purpose — see the module note. A field this
/// adapter does not read is not mapped at all, so a later capture that gives them
/// meaning has to add them deliberately.
#[derive(Debug, Default, Clone, Deserialize)]
struct ModelRemains {
    #[serde(default, deserialize_with = "lenient_text")]
    model_name: Option<String>,
    #[serde(default, deserialize_with = "lenient_millisecond_epoch")]
    end_time: Option<Timestamp>,
    #[serde(default, deserialize_with = "lenient_millisecond_epoch")]
    weekly_end_time: Option<Timestamp>,
    #[serde(default, deserialize_with = "lenient_integer")]
    current_interval_status: Option<i64>,
    #[serde(default, deserialize_with = "lenient_integer")]
    current_weekly_status: Option<i64>,
    #[serde(default, deserialize_with = "lenient_number")]
    current_interval_remaining_percent: Option<f64>,
    #[serde(default, deserialize_with = "lenient_number")]
    current_weekly_remaining_percent: Option<f64>,
}

/// One of the two spans a model row reports: the five-hour interval or the week.
#[derive(Debug, Clone, Copy)]
struct Span {
    /// The id suffix and the provider's word for this span.
    suffix: &'static str,
    /// The short length label a person reads in the window name.
    length: &'static str,
    duration_secs: u64,
    resets_at: Option<Timestamp>,
    status: Option<i64>,
    remaining_percent: Option<f64>,
}

fn normalise(models: Vec<ModelRemains>, credits: Option<f64>) -> Observation {
    let mut used_ids = HashSet::new();
    let windows: Vec<Window> = models
        .iter()
        .flat_map(|model| model_windows(model, &mut used_ids))
        .collect();

    Observation {
        // The captured body names no plan; the model is the only name it gives, and
        // that name is already on every window.
        plan: None,
        windows,
        // Credits are a count, not money: one number for the whole account, and only
        // when the body stated one.
        balances: credits
            .map(|value| Balance {
                value,
                unit: Unit::Credits,
            })
            .into_iter()
            .collect(),
        ..Observation::default()
    }
}

/// The windows one model row describes, interval first, minus the ones it marks as not
/// applicable.
fn model_windows(model: &ModelRemains, used_ids: &mut HashSet<String>) -> Vec<Window> {
    let model_name = model
        .model_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let model_id = model_name
        .map(slug)
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL_ID.to_string());
    let display = model_name.unwrap_or(model_id.as_str());

    [
        Span {
            suffix: "interval",
            length: "5h",
            duration_secs: FIVE_HOUR_SECS,
            resets_at: model.end_time,
            status: model.current_interval_status,
            remaining_percent: model.current_interval_remaining_percent,
        },
        Span {
            suffix: "weekly",
            length: "7d",
            duration_secs: WEEK_SECS,
            resets_at: model.weekly_end_time,
            status: model.current_weekly_status,
            remaining_percent: model.current_weekly_remaining_percent,
        },
    ]
    .into_iter()
    .filter(|span| span.status != Some(STATUS_NOT_APPLICABLE))
    .map(|span| {
        let id = dedupe_id(format!("{model_id}-{}", span.suffix), used_ids);
        // The provider sends what is left; the used share is its complement. The
        // shared clamp keeps both sides inside 0–100 and rejects a non-finite reading.
        let used_percent = span.remaining_percent.map(|remaining| 100.0 - remaining);
        let (used_percent, remaining_percent) = percentages(used_percent, None, None);

        Window {
            id,
            name: format!("{display} · {}", span.length),
            // The provider sends no primary mark: the coordinator promotes the
            // shortest window (C30).
            primary: false,
            kind: WindowKind::Recurring,
            duration_secs: Some(span.duration_secs),
            anchor: None,
            starts_at: None,
            resets_at: span.resets_at,
            expires_at: None,
            // The capture's counts were zero; the amount fields stay empty so a zero
            // count can never be read as "0 of 0 used".
            used: None,
            limit: None,
            remaining: None,
            used_percent,
            remaining_percent,
        }
    })
    .collect()
}

/// What a non-2xx answer means, and the short redacted snippet that explains it.
///
/// A 401 or a 403 is the key's fault — a domestic key on the international host is
/// exactly that — and is worth falling back for. A 429 is the provider asking us to
/// slow down. Everything else, including 5xx, is the host being unavailable.
/// `Retry-After` is deliberately not read: retry timing belongs to the coordination
/// layer, and a header must never become data.
fn provider_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let kind = classify_status(status, true);

    let text = String::from_utf8_lossy(body);
    let message = refusal_message(kind, "the API key", &status_location(status, None));

    failure_with_snippet(
        kind,
        message,
        &text,
        redactor,
        SNIPPET_CHARS,
        MAX_ERROR_CHARS,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{
        DOMESTIC_BASE_URL, FIVE_HOUR_SECS, INTERNATIONAL_BASE_URL, ModelRemains, REMAINS_PATH,
        WEEK_SECS, base_urls, credits_of, host_of, host_role, model_windows,
    };
    use crate::common::endpoint_url;
    use quorgi_core::domain::{Account, AccountId, CredentialKind, CredentialRef, ProviderId};
    use toml_edit::Table;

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
    fn a_credit_count_is_read_wherever_the_body_puts_it() {
        for (body, expected) in [
            (r#"{"points_balance":"14000"}"#, Some(14_000.0)),
            (r#"{"point_balance":0}"#, Some(0.0)),
            (r#"{"credits_balance":"250.5"}"#, Some(250.5)),
            (r#"{"data":{"credit_balance":8}}"#, Some(8.0)),
            (r#"{"model_remains":[]}"#, None),
            (r#"{"points_balance":null}"#, None),
            (r#"{"points_balance":"not a number"}"#, None),
            // The request counts sit beside credits in the same body and are not them.
            (r#"{"current_interval_total_count":7}"#, None),
        ] {
            let body: serde_json::Value = serde_json::from_str(body).expect("json");
            assert_eq!(credits_of(&body), expected, "{body}");
        }
    }

    #[test]
    fn an_empty_configured_host_is_ignored() {
        let mut options = Table::new();
        options.insert("base_url", toml_edit::value("   "));

        assert_eq!(base_urls(&account(options)).len(), 2);
    }

    #[test]
    fn the_path_is_appended_once_to_an_origin() {
        assert_eq!(
            endpoint_url("https://api.minimax.io", REMAINS_PATH),
            "https://api.minimax.io/v1/token_plan/remains"
        );
        assert_eq!(
            endpoint_url("https://api.minimaxi.com//", REMAINS_PATH),
            "https://api.minimaxi.com/v1/token_plan/remains"
        );
    }

    #[test]
    fn a_base_that_already_names_the_endpoint_is_not_doubled() {
        assert_eq!(
            endpoint_url(
                "https://api.minimaxi.com/v1/token_plan/remains",
                REMAINS_PATH
            ),
            "https://api.minimaxi.com/v1/token_plan/remains"
        );
        assert_eq!(
            endpoint_url(
                "https://api.minimaxi.com/v1/token_plan/remains/",
                REMAINS_PATH
            ),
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
    fn a_model_names_its_windows_after_itself() {
        let model = ModelRemains {
            model_name: Some("General".to_string()),
            ..ModelRemains::default()
        };
        let mut used = HashSet::new();

        let windows = model_windows(&model, &mut used);

        let ids: Vec<&str> = windows.iter().map(|window| window.id.as_str()).collect();
        assert_eq!(ids, vec!["general-interval", "general-weekly"]);
        assert_eq!(windows[0].name, "General · 5h");
        assert_eq!(windows[1].name, "General · 7d");
        assert_eq!(windows[0].duration_secs, Some(FIVE_HOUR_SECS));
        assert_eq!(windows[1].duration_secs, Some(WEEK_SECS));
    }

    #[test]
    fn a_row_without_a_model_name_still_gets_named_windows() {
        let model = ModelRemains::default();
        let mut used = HashSet::new();

        let windows = model_windows(&model, &mut used);

        assert_eq!(windows[0].id, "model-interval");
        assert_eq!(windows[0].name, "model · 5h");
    }
}
