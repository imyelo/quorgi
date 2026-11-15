//! The Z.ai GLM adapter: up to three GETs, two quota windows identified by unit, and
//! the account's money.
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
//! One refresh is one request when the quota call fails, and three when it succeeds:
//! the quota response is followed by `/api/biz/customer-package-reset/list`, the
//! account's reset cards, and `/api/biz/account/query-customer-account-report`, what
//! the account holds. Both detail requests carry the same key and headers, and are
//! made only after the quota body parsed: a failed quota call stays a single request.
//! A failed detail call — transport, non-2xx, a failure envelope, malformed JSON,
//! `data: null`, a body that does not describe the thing asked for — is not a failed
//! refresh: the observation is still `ok`, with `reset_cards: None` and no balance,
//! because no answer is not zero cards and not zero money. Two empty reset arrays are
//! an answer, and become `count: 0` with an empty card list.
//!
//! The account report states money in the main unit and carries no currency field, so
//! the host of the request decides it: `bigmodel.cn` and its subdomains — the mainland
//! host — bill in yuan, every other host, including a relay in front of either, in
//! dollars. The default base is the international one, so "not said" is dollars.
//! `availableBalance` is what can be spent today and wins; when that field is absent or
//! `null` the `balance` field answers instead, and when neither is a number the report
//! carries no balance. `0E-9` is a valid JSON zero and a real balance: an account that
//! holds nothing says so, which is different from an endpoint that said nothing.
//! `creditStatus`, `frozenBalance` and the spend fields describe credit and history,
//! not what is left, so they are not read.
//!
//! Reset entries are counted only when `available` is not explicitly `false`; a
//! missing `available` counts as available. `grantType` is where the card came from,
//! not its state, so each included card is `"available"`. `expireTime` is Beijing
//! time with no zone marker (`YYYY-MM-DD HH:mm:ss`), so it is read as UTC+8. One
//! unreadable expiry drops only that card: an absent `expires_at` would claim the
//! card never expires, which the provider never said. The count still follows the
//! available entries, so it can exceed the number of dated cards.
//!
//! A live capture (2026-11-14) shows the account's quota
//! windows are identified by an enum, not by a name: `unit` 3 is the 5-hour window and
//! `unit` 6 the week, and `number` is a multiple — both 7 and 1 have been observed for
//! the weekly window — so it is not bound. The adapter turns that enum into a
//! duration (18 000 s, 604 800 s), which gives the window its id (`5h`, `7d`) and the
//! coordinator its shortest-window ordering (C30). An unknown or missing `unit`
//! invents no duration: the id falls back to a provider key, else the name slug, else
//! the `type` label. `type` is a category (`CREDIT_LIMIT`), never the display name
//! when a duration identifies the window.
//!
//! `nextResetTime` is documented as a **millisecond** epoch, so it is converted by
//! that meaning through [`Timestamp::from_millisecond`] — never by guessing from the
//! number's magnitude. A seconds-typed field, when one appears, is read as seconds.
//!
//! Counts keep the provider's own names: `currentValue` is what the window used,
//! `usage` is its limit and `remaining` is what is left. All three stay `Unit::Unknown` —
//! the provider does not say what they count — and none is derived from a percentage.
//! Percentages follow the same rule as every other number here: the provider's own
//! percentage wins; one is derived from used/limit only when it is absent, and only
//! from a positive limit. A limit the provider did not send stays absent — a window
//! with usage and no limit gets no percentage rather than an invented bound. No
//! balance is derived from these numbers: a figure read off a percentage would be our
//! arithmetic, not the provider's money.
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
//! One real response was captured on 2026-11-14 and is replayed from
//! `tests/fixtures/recorded/zai-2026-11-14/`: two `CREDIT_LIMIT` windows, `unit` 3 and
//! 6, with `usage`, `currentValue`, `remaining`, `percentage` and — on the weekly one —
//! `nextResetTime`. The rest of the fixtures are synthetic variants of that shape,
//! covering missing fields, string numbers and seconds-typed resets. The account report
//! was captured from the same key and host on 2026-11-15: `availableBalance`,
//! `frozenBalance` and `totalSpendAmount` are all `0E-9`, and `creditStatus` is
//! `NOT_OPEN`, which is a zero balance rather than a missing one. The response is
//! still read through a permissive envelope (`data.limits`, or a top-level `limits`,
//! with common aliases per field) and each window entry is parsed on its own, so a
//! wrong guess about one name costs one field, not the body.

use std::collections::HashSet;

use jiff::Timestamp;
use serde::Deserialize;

use quorgi_core::domain::{
    Account, Balance, Failure, Observation, ResetCard, ResetCards, Status, Unit, Window, WindowKind,
};
use quorgi_core::normalise::{dedupe_id, percentages, slug, window_id, window_name};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::common::{
    MAX_ERROR_CHARS, base_url_or, classify_status, describe_http_error, endpoint_url,
    failure_with_snippet, lenient_bool, lenient_integer, lenient_number, lenient_seconds,
    lenient_text, number_value, refusal_message, status_location, timestamp_from_milliseconds,
    timestamp_from_seconds, unknown_unit,
};
use crate::http::{HttpClient, HttpRequest, USER_AGENT};

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "zai";

/// Where Z.ai's quota API lives when an account does not override it.
pub const DEFAULT_BASE_URL: &str = "https://api.z.ai";

/// The mainland host. An account selects it with `base_url`; the adapter cannot tell
/// which host issued a key, so it never guesses.
pub const DOMESTIC_BASE_URL: &str = "https://open.bigmodel.cn";

/// The quota path, identical on both hosts.
pub const QUOTA_PATH: &str = "/api/monitor/usage/quota/limit";

/// Where an account's reset cards are listed, on both hosts.
pub const RESET_PATH: &str = "/api/biz/customer-package-reset/list";

/// Where the account's money is reported, on both hosts.
pub const BALANCE_PATH: &str = "/api/biz/account/query-customer-account-report";

/// The one query the reset list takes: the personal package.
const RESET_QUERY: &str = "?targetType=PERSONAL";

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

/// The `options` keys this adapter reads.
pub const OPTIONS: &[&str] = &["base_url"];

/// The endpoint paths this adapter asks at, on either host.
pub const ENDPOINT_PATHS: &[&str] = &[QUOTA_PATH, RESET_PATH, BALANCE_PATH];

/// Fetches and normalises one account: provider data, or the failure that explains it.
///
/// This is the refresh unit: it may issue one request (a failed quota call) or three
/// (quota, the reset-card list, the account report). The adapter knows nothing about a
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
    let base = base_url_or(account, DEFAULT_BASE_URL);
    let url = endpoint_url(&base, QUOTA_PATH);

    let response = match ctx.http.execute(&signed_get(&url, key)) {
        Ok(response) => response,
        Err(error) => {
            return Err(Failure {
                status: Status::Unavailable,
                message: describe_http_error(&error, &redactor, MAX_ERROR_CHARS),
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

    // The quota answer parsed, so the refresh is a success whatever the detail calls
    // do. The reset list and the account report are the second and third requests of
    // this refresh.
    let reset_cards = fetch_reset_cards(&base, key, ctx.http);
    let balances = fetch_balance(&base, key, ctx.http);

    Ok(normalise(&body, ctx.now, reset_cards, balances))
}

/// One GET of this adapter: the bare key, an explicit JSON accept, and quorgi's own
/// user agent. Every endpoint here takes the same credential and headers.
fn signed_get(url: &str, key: &str) -> HttpRequest {
    HttpRequest::get(url)
        .header("Authorization", key)
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT)
}

/// The URL of one detail endpoint for a base: whatever the base already names of the
/// other endpoints is stripped first, so a base holding the full quota URL and a bare
/// host reach the same place. A relay path prefix is kept.
fn detail_url(base: &str, path: &str, query: &str) -> String {
    let base = base.trim_end_matches('/');
    // Accept any of the endpoints, with or without its query, as a base; a relay path
    // prefix stays in front of the endpoint either way.
    let base = base.strip_suffix(RESET_QUERY).unwrap_or(base);
    let base = base.strip_suffix(RESET_PATH).unwrap_or(base);
    let prefix = base.strip_suffix(QUOTA_PATH).unwrap_or(base);
    format!("{prefix}{path}{query}")
}

/// Where the reset list lives for one base.
fn reset_cards_url(base: &str) -> String {
    detail_url(base, RESET_PATH, RESET_QUERY)
}

/// The reset cards the account holds, or `None` when the endpoint did not answer
/// usefully.
///
/// The refresh already succeeded: every failure here is an absent detail, never an
/// error and never a count of zero. A missing bucket counts as empty when the other
/// one is an array; a bucket of the wrong type, both buckets absent, or `data` absent
/// means the body did not describe the list.
fn fetch_reset_cards(base: &str, key: &str, http: &dyn HttpClient) -> Option<ResetCards> {
    let response = http
        .execute(&signed_get(&reset_cards_url(base), key))
        .ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }

    let body: ResetListResponse = serde_json::from_slice(&response.body).ok()?;
    if matches!(body.success, Some(false)) {
        return None;
    }
    // Zhipu-family APIs say `code: 200` on success and `code: 0` on some endpoints.
    // A body that names another code at HTTP 200 did not answer the question.
    if body
        .code
        .filter(|code| code.is_finite())
        .is_some_and(|code| !matches!(code.round() as i64, 0 | 200))
    {
        return None;
    }

    let data = body.data.as_ref()?;
    let mut available = 0_u32;
    let mut cards = Vec::new();
    let mut saw_bucket = false;

    for bucket in ["fiveHourResets", "weekResets"] {
        let Some(value) = data.get(bucket) else {
            continue;
        };
        let entries = value.as_array()?;
        saw_bucket = true;
        for entry in entries {
            let Ok(card) = serde_json::from_value::<ResetEntry>(entry.clone()) else {
                continue;
            };
            // An explicit `false` is spent or expired history; absent is not a denial.
            if card.available == Some(false) {
                continue;
            }
            available += 1;
            // A card the endpoint vouched for but cannot date is not a card that never
            // expires: drop just this one and keep the rest.
            if let Some(expires_at) = card.expire_time.as_deref().and_then(beijing_time) {
                cards.push(ResetCard {
                    expires_at: Some(expires_at),
                    status: "available".to_string(),
                });
            }
        }
    }

    saw_bucket.then_some(ResetCards {
        count: available,
        cards: Some(cards),
    })
}

/// The account's money, or nothing when the endpoint did not answer usefully.
///
/// `GET /api/biz/account/query-customer-account-report` reports what the account holds.
/// `availableBalance` is the spendable figure and wins; when it is absent or `null`,
/// `balance` answers instead, and when neither is a finite number the report carries no
/// balance. The body has no currency field, so [`currency`] reads the host.
///
/// The refresh already succeeded: every failure here is an absent detail, never an
/// error and never a balance of zero. A zero the provider sent is a balance and is kept.
fn fetch_balance(base: &str, key: &str, http: &dyn HttpClient) -> Vec<Balance> {
    let Some(value) = balance_value(base, key, http) else {
        return Vec::new();
    };

    vec![Balance {
        value,
        unit: Unit::Usd {
            currency: currency(base).to_string(),
        },
    }]
}

/// The amount the account report states, after the two fields are tried in order.
fn balance_value(base: &str, key: &str, http: &dyn HttpClient) -> Option<f64> {
    let url = detail_url(base, BALANCE_PATH, "");
    let response = http.execute(&signed_get(&url, key)).ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }

    let body: AccountReportResponse = serde_json::from_slice(&response.body).ok()?;
    if matches!(body.success, Some(false)) {
        return None;
    }
    // The same envelope rule as the reset list: `code: 200` is success, `code: 0` on
    // some endpoints, and any other code at HTTP 200 did not answer the question.
    if body
        .code
        .filter(|code| code.is_finite())
        .is_some_and(|code| !matches!(code.round() as i64, 0 | 200))
    {
        return None;
    }

    let data = body.data.as_ref()?;
    ["availableBalance", "balance"]
        .iter()
        .find_map(|name| data.get(*name).and_then(number_value))
}

/// The currency the account report is denominated in, read from the host because the
/// body carries none.
///
/// The mainland host bills in yuan, every other host in dollars: a relay in front of
/// either keeps its own hostname, and the default base is the international one, so a
/// host quorgi cannot recognise is dollars.
fn currency(base: &str) -> &'static str {
    let host = base
        .split_once("://")
        .map_or(base, |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host = host
        .split(':')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();

    let domestic = host == "bigmodel.cn" || host.ends_with(".bigmodel.cn");
    if domestic { "CNY" } else { "USD" }
}

/// `expireTime` as the provider writes it: Beijing time, no zone marker. Reading it as
/// UTC would shift every card by eight hours.
fn beijing_time(text: &str) -> Option<Timestamp> {
    let civil = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M:%S", text.trim()).ok()?;
    let zoned = civil
        .to_zoned(jiff::tz::TimeZone::fixed(jiff::tz::offset(8)))
        .ok()?;
    Some(zoned.timestamp())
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
    /// The provider's category label (`CREDIT_LIMIT`, `TIME_LIMIT`). It classifies the
    /// window, it does not name it: with a duration the display name is the duration,
    /// and this label is only a last-resort id and display fallback.
    #[serde(rename = "type", default, deserialize_with = "lenient_text")]
    kind: Option<String>,
    /// The provider's window class: 3 is the 5-hour window, 6 the week. The `number`
    /// field is a multiple sent alongside (7 and 1 both occur for unit 6), so it is
    /// deliberately not read; the enum alone decides.
    #[serde(default, deserialize_with = "lenient_integer")]
    unit: Option<i64>,
    /// The share of the window already used, 0–100, as the provider states it.
    #[serde(
        default,
        alias = "percent",
        alias = "usedPercent",
        alias = "used_percent",
        deserialize_with = "lenient_number"
    )]
    percentage: Option<f64>,
    /// What the window has used; Z.ai calls it `currentValue`.
    #[serde(
        default,
        alias = "currentValue",
        alias = "current_value",
        deserialize_with = "lenient_number"
    )]
    used: Option<f64>,
    /// The window's allowance; Z.ai calls it `usage`.
    #[serde(
        default,
        alias = "total",
        alias = "usage",
        deserialize_with = "lenient_number"
    )]
    limit: Option<f64>,
    /// What is left, in the same unknown unit as the counts.
    #[serde(default, deserialize_with = "lenient_number")]
    remaining: Option<f64>,
    /// The documented reset field: a millisecond epoch.
    #[serde(default, alias = "nextResetTime", deserialize_with = "lenient_integer")]
    next_reset_time: Option<i64>,
    /// A seconds-typed absolute reset, when a variant of the API sends one.
    #[serde(
        default,
        alias = "resetTime",
        alias = "reset_at",
        deserialize_with = "lenient_integer"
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

/// The duration a window `unit` means. Anything not measured is unknown: a unit
/// outside this map must fall back to whatever else identifies the window, never to a
/// guessed length.
fn unit_duration(unit: Option<i64>) -> Option<u64> {
    match unit {
        Some(3) => Some(18_000),
        Some(6) => Some(604_800),
        _ => None,
    }
}

impl LimitPayload {
    /// The window's length: the provider's explicit duration wins, else the `unit`
    /// enum decides. An unknown unit adds nothing.
    fn duration_secs(&self) -> Option<u64> {
        self.window_seconds.or_else(|| unit_duration(self.unit))
    }

    /// When this window resets: the documented millisecond field first, then a
    /// seconds-typed instant, then a relative countdown.
    fn resets_at(&self, now: Timestamp) -> Option<Timestamp> {
        self.next_reset_time
            .and_then(timestamp_from_milliseconds)
            .or_else(|| {
                self.resets_at_seconds
                    .filter(|seconds| *seconds > 0)
                    .and_then(timestamp_from_seconds)
            })
            .or_else(|| {
                self.reset_after_seconds
                    .map(|seconds| {
                        let seconds = i64::try_from(seconds).unwrap_or(i64::MAX);
                        now.as_second().saturating_add(seconds)
                    })
                    .and_then(timestamp_from_seconds)
            })
    }
}

// --- Reset cards --------------------------------------------------------------

/// The reset-list envelope. It shares the Zhipu family's `code` / `success` / `msg`
/// shape with the quota endpoint, so the same lenient readers apply. `data` stays a
/// JSON value: the two buckets are read by name, so one entry's odd field costs that
/// entry, not the list.
#[derive(Debug, Default, Deserialize)]
struct ResetListResponse {
    #[serde(default, deserialize_with = "lenient_number")]
    code: Option<f64>,
    #[serde(default, deserialize_with = "lenient_bool")]
    success: Option<bool>,
    data: Option<serde_json::Value>,
}

/// One reset card as the provider described it.
#[derive(Debug, Default, Deserialize)]
struct ResetEntry {
    /// `false` means spent or expired. Absent is not a denial.
    #[serde(default, deserialize_with = "lenient_bool")]
    available: Option<bool>,
    /// Beijing time, `YYYY-MM-DD HH:mm:ss`, with no zone marker.
    #[serde(
        rename = "expireTime",
        default,
        alias = "expire_time",
        deserialize_with = "lenient_text"
    )]
    expire_time: Option<String>,
}

// --- Account report -----------------------------------------------------------

/// The account-report envelope. It shares the Zhipu family's `code` / `success` shape,
/// so the same lenient readers apply. `data` stays a JSON value: the two amount fields
/// are read by name, so one unexpected field costs nothing.
#[derive(Debug, Default, Deserialize)]
struct AccountReportResponse {
    #[serde(default, deserialize_with = "lenient_number")]
    code: Option<f64>,
    #[serde(default, deserialize_with = "lenient_bool")]
    success: Option<bool>,
    data: Option<serde_json::Value>,
}

// --- Normalisation ------------------------------------------------------------

fn normalise(
    body: &QuotaResponse,
    now: Timestamp,
    reset_cards: Option<ResetCards>,
    balances: Vec<Balance>,
) -> Observation {
    let mut used_ids = HashSet::new();
    let windows: Vec<Window> = body
        .limit_entries()
        .iter()
        .filter_map(|entry| serde_json::from_value::<LimitPayload>(entry.clone()).ok())
        .map(|payload| build_window(&payload, now, &mut used_ids))
        .collect();

    Observation {
        plan: body.plan(),
        windows,
        // The account report is the only source of money here; the quota windows never
        // become a balance, because a percentage of an unknown allowance is not an
        // amount the provider stated.
        balances,
        unlimited: false,
        reset_cards,
        // The provider sends no observation time of its own; `observed_at` is the
        // moment quorgi read the answer.
        source_time: None,
    }
}

fn build_window(payload: &LimitPayload, now: Timestamp, used_ids: &mut HashSet<String>) -> Window {
    let duration_secs = payload.duration_secs();
    let mut base_id = window_id(
        payload.key.as_deref(),
        duration_secs,
        payload.name.as_deref(),
    );

    // `window_id` answers "window" only when the entry had no key, no duration and no
    // name. The provider's own category label is then the last stable thing it gave us.
    if base_id == "window" {
        base_id = payload
            .kind
            .as_deref()
            .map(slug)
            .filter(|kind| !kind.is_empty())
            .unwrap_or(base_id);
    }

    // `type` classifies the window; it is not its name. When a duration identifies the
    // window the display name is that duration, so a weekly window is not shown as
    // `CREDIT_LIMIT`.
    let display_name = payload.name.as_deref().or_else(|| {
        if duration_secs.is_none() {
            payload.kind.as_deref()
        } else {
            None
        }
    });
    let name = window_name(display_name, &base_id);
    let id = dedupe_id(base_id, used_ids);
    let (used_percent, remaining_percent) =
        percentages(payload.percentage, payload.used, payload.limit);

    Window {
        id,
        name,
        // Z.ai marks no window: the coordinator's fallback picks the shortest (C30).
        primary: false,
        kind: WindowKind::Recurring,
        duration_secs,
        anchor: None,
        starts_at: None,
        resets_at: payload.resets_at(now),
        expires_at: None,
        // The provider's counts are kept as they arrived. Z.ai does not say what they
        // count, so the unit stays unknown rather than being guessed.
        used: unknown_unit(payload.used),
        limit: unknown_unit(payload.limit),
        remaining: unknown_unit(payload.remaining),
        used_percent,
        remaining_percent,
    }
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

    let status = match classify_status(http_status, false) {
        Status::Unauthenticated => Status::Unauthenticated,
        http_kind => match code {
            Some(401) => Status::Unauthenticated,
            Some(429) => Status::RateLimited,
            _ => http_kind,
        },
    };

    let location = status_location(http_status, code);
    let message = refusal_message(status, "the API key", &location);

    Some(failure_with_snippet(
        status,
        message,
        body.msg.as_deref().unwrap_or_default(),
        redactor,
        MAX_ERROR_CHARS / 2,
        MAX_ERROR_CHARS,
    ))
}

/// The fallback for a body that was not the provider's envelope at all — a proxy's
/// HTML page, a truncated answer — so only the status can classify it.
fn raw_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let text = String::from_utf8_lossy(body);
    let kind = classify_status(status, false);
    let message = refusal_message(kind, "the API key", &status_location(status, None));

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
    use super::{
        BALANCE_PATH, DOMESTIC_BASE_URL, QUOTA_PATH, beijing_time, currency, detail_url,
        reset_cards_url,
    };
    use crate::common::endpoint_url;

    fn instant(text: &str) -> jiff::Timestamp {
        text.parse().expect("timestamp")
    }

    #[test]
    fn both_hosts_carry_the_quota_path() {
        assert_eq!(
            endpoint_url("https://api.z.ai", QUOTA_PATH),
            "https://api.z.ai/api/monitor/usage/quota/limit"
        );
        assert_eq!(
            endpoint_url(DOMESTIC_BASE_URL, QUOTA_PATH),
            "https://open.bigmodel.cn/api/monitor/usage/quota/limit"
        );
    }

    #[test]
    fn a_base_url_naming_the_endpoint_is_not_extended_again() {
        assert_eq!(
            endpoint_url(
                "https://api.z.ai/api/monitor/usage/quota/limit/",
                QUOTA_PATH
            ),
            "https://api.z.ai/api/monitor/usage/quota/limit"
        );
        assert_eq!(
            endpoint_url("https://gateway.example.com/zai/", QUOTA_PATH),
            "https://gateway.example.com/zai/api/monitor/usage/quota/limit"
        );
    }

    #[test]
    fn the_reset_url_follows_the_quota_base_and_keeps_a_relay_prefix() {
        for (base, expected) in [
            (
                "https://api.z.ai",
                "https://api.z.ai/api/biz/customer-package-reset/list?targetType=PERSONAL",
            ),
            (
                "https://open.bigmodel.cn/",
                "https://open.bigmodel.cn/api/biz/customer-package-reset/list?targetType=PERSONAL",
            ),
            (
                "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
                "https://open.bigmodel.cn/api/biz/customer-package-reset/list?targetType=PERSONAL",
            ),
            (
                "https://gateway.example.com/zai/",
                "https://gateway.example.com/zai/api/biz/customer-package-reset/list?targetType=PERSONAL",
            ),
            (
                "https://api.z.ai/api/biz/customer-package-reset/list?targetType=PERSONAL",
                "https://api.z.ai/api/biz/customer-package-reset/list?targetType=PERSONAL",
            ),
            (
                "https://api.z.ai/api/biz/customer-package-reset/list",
                "https://api.z.ai/api/biz/customer-package-reset/list?targetType=PERSONAL",
            ),
        ] {
            assert_eq!(reset_cards_url(base), expected, "{base}");
        }
    }

    #[test]
    fn the_balance_url_follows_the_quota_base_and_keeps_a_relay_prefix() {
        for (base, expected) in [
            (
                "https://api.z.ai",
                "https://api.z.ai/api/biz/account/query-customer-account-report",
            ),
            (
                "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
                "https://open.bigmodel.cn/api/biz/account/query-customer-account-report",
            ),
            (
                "https://gateway.example.com/zai/",
                "https://gateway.example.com/zai/api/biz/account/query-customer-account-report",
            ),
            (
                "https://api.z.ai/api/biz/customer-package-reset/list?targetType=PERSONAL",
                "https://api.z.ai/api/biz/account/query-customer-account-report",
            ),
        ] {
            assert_eq!(detail_url(base, BALANCE_PATH, ""), expected, "{base}");
        }
    }

    #[test]
    fn the_reports_currency_comes_from_the_host() {
        for (base, expected) in [
            ("https://open.bigmodel.cn", "CNY"),
            ("https://open.bigmodel.cn/", "CNY"),
            ("https://bigmodel.cn/api/monitor/usage/quota/limit", "CNY"),
            ("https://API.BIGMODEL.CN", "CNY"),
            ("https://api.z.ai", "USD"),
            ("https://gateway.example.com/zai", "USD"),
            ("https://notbigmodel.cn", "USD"),
            ("https://bigmodel.cn.evil.example.com", "USD"),
        ] {
            assert_eq!(currency(base), expected, "{base}");
        }
    }

    #[test]
    fn a_beijing_expiry_is_read_as_utc_plus_eight() {
        assert_eq!(
            beijing_time("2026-12-22 23:59:59"),
            Some(instant("2026-12-22T15:59:59Z")),
            "23:59:59 in Beijing is 15:59:59 UTC"
        );
        assert_eq!(
            beijing_time(" 2026-11-15 21:53:38 "),
            Some(instant("2026-11-15T13:53:38Z"))
        );
        assert_eq!(
            beijing_time("2026-12-22T23:59:59Z"),
            None,
            "a zoned form is not the shape the provider sends"
        );
        assert_eq!(beijing_time("not a date"), None);
        assert_eq!(beijing_time(""), None);
    }
}
