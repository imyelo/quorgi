//! The Qianwen AI platform adapter: two POSTs for the personal Token Plan, one for the
//! pay-as-you-go balance.
//!
//! Qianwen AI (`qianwenai.com`) is Alibaba's model platform. Its Token Plan has no
//! quota endpoint that accepts the plan key: an `sk-sp-…` key authorises model calls
//! and nothing else, and a console request carrying it answers `NotLogined`. The quota
//! lives behind the account session that the official `qianwen` CLI maintains, so the
//! adapter reads the access token from this account's configured credential and never
//! refreshes it (ADR-0001). A token the CLI refreshed after a re-login is picked up on
//! the next refresh; an expired one becomes `unauthenticated`.
//!
//! The CLI is not a runtime dependency. It is only one way to obtain a token:
//!
//! - `credential.kind = "keychain"` reads the CLI's `qianwen-cli/cli_credentials`
//!   entry (macOS `security`, Linux `secret-tool`) when the CLI is installed and
//!   logged in. That path is read-only. The CLI's encrypted-file fallback cannot be
//!   decrypted by quorgi; a plaintext fallback file can be read with
//!   `credential.kind = "file"`, which accepts the CLI's top-level `access_token`.
//! - `credential.kind = "managed"` is quorgi's own login: `quorgi auth login
//!   <account>` runs the same PKCE device flow and writes the token under quorgi's
//!   config directory, with no CLI and no Node needed. The token expires on the
//!   server's schedule; there is no refresh endpoint, so the fix is another login.
//!
//! Once a token is in either source, every call here is plain HTTP. Uninstalling the
//! CLI does not break an account whose token is still valid. The observed lifetime of
//! the sign-in token was about 48 hours (2026-11-16); the CLI warns at four hours and
//! re-login is the only renewal it has.
//!
//! # Lineage
//!
//! Qianwen AI is a branded tenant of the Bailian / Model Studio console gateway, not a
//! look-alike protocol. The two use the same `BroadScopeAspnGateway` action, the same
//! `sfm_bailian` product, the same `p_efm` / `ONE_CONSOLE` / `protocol: V2` context,
//! the same Zelda `DataV2` double envelope, and the same usage API string. The
//! differences are the host (`cs-data.qianwenai.com` vs `bailian-cs.console.aliyun.com`),
//! the `consoleSite` (`QIANWENAI` vs `BAILIAN_ALIYUN`), the root credential (OAuth
//! device token vs Alibaba AK/SK), and the balance (`BssOpenAPI-V3` on the flat API
//! here; the `bl` CLI has no balance call at all). A future Bailian provider should
//! share the gateway mechanics, not this adapter's credential flow. A Qianwen managed
//! token is **not** assumed to work on `bailian-cs`: cross-tenant acceptance is
//! unverified and `consoleSite` may bind the account.
//!
//! Qoder is a separate product stack. Its `/usage` reads Qoder Plan Credits from an
//! encrypted, signed API; it is not a Qianwen or Bailian quota source, and its BYOK
//! preset only points model calls at this platform.
//!
//! # The envelope
//!
//! The console gateway answers a Zelda `DataV2` double envelope. A successful body can
//! carry `errorCode: ""` and `errorMsg: ""`; an empty scalar is not a failure signal.
//! A non-empty `BailianGateway.Login.NotLogined` or `ConsoleNeedLogin` is the session's
//! fault, and the flat API can answer HTTP 200 with `successResponse: false` for the
//! same condition.
//!
//! # The exchange
//!
//! One refresh is at most three POSTs:
//!
//! 1. `POST {base}/data/v2/api.json` mints a short-lived console token from the
//!    sign-in token (`ModelStudioRegional / GenerateCLIAccessToken`, version
//!    `2026-02-10`).
//! 2. `POST {console}/cli/api.json` asks the console gateway for the personal Token
//!    Plan's windows (`…/tokenplan/personal/api/v2/usage`). The gateway wants the
//!    minted token, a form body carrying `params` and `region=cn-beijing`, and the
//!    `QIANWENAI` console context.
//! 3. `POST {base}/data/v2/api.json` reads the pay-as-you-go balance
//!    (`BssOpenAPI-V3 / GetFundAccountAvailableAmount`) with the sign-in token.
//!
//! The balance call is the only one allowed to fail quietly: a balance endpoint that
//! is down says nothing about the plan's windows, so the observation stays `ok` with
//! no balance. A failed mint or a failed window call fails the refresh.
//!
//! `options.base_url` overrides the CLI API host for a mirror or a test. The console
//! gateway host is fixed: it is a different service, and nothing on this machine
//! showed it moving with the API host.
//!
//! # The windows
//!
//! **The live personal contract is monthly-only.** A real `QIANWENAI` personal
//! account answered only `per1MonthPercentage` + `per1MonthResetTime` on 2026-11-16.
//! `per1WeekPercentage` is the legacy cycle, and `per5HourPercentage` belongs to the
//! Bailian/team consoles; neither has been observed on this site. The reader accepts
//! any of the three anyway, so a capture that adds a window is used rather than
//! dropped, and the docs do not mistake the legacy shape for a promise.
//!
//! Each present ratio is a **used** ratio in 0..1, not a percentage, beside a reset
//! in milliseconds since the epoch:
//!
//! - `5h` / `5-hour`, duration 18 000 s;
//! - `7d` / `Weekly`, duration 604 800 s;
//! - `monthly` / `Monthly`, **no duration**: a subscription month is not always 30
//!   days, and the body does not state one. The reset moment is exact; the length is
//!   not guessed.
//!
//! A window with no ratio is absent, not zero: the plan may not have that window, and
//! an account that used nothing sends `0`. A ratio outside 0..1 is dropped rather than
//! rescaled into a percentage — the field is a ratio, and a wrong-scale reading is a
//! changed contract, not a number to repair. A response with no usable window is a
//! successful answer with no windows; the account is shown without one.
//!
//! The gateway sends no plan name on this endpoint. None is invented; the plan name
//! would need the subscription endpoint, which this adapter does not ask.
//!
//! # Balance
//!
//! `AvailableAmount` is money in the currency the body names (`Currency`, `CNY` when
//! absent), read as a signed number. A negative available amount is a debt the
//! provider states and is kept as it is; `UnpaidAmount` is a separate figure describing
//! the same debt and is not added to it. `CreditAmount` and `CashAmount` are components
//! of the balance, not the balance itself, so they are not read.
//!
//! # Evidence status
//!
//! No Qianwen account exists on this machine, so this adapter has **no local success
//! capture**. The two failure shapes were captured live on 2026-11-16 with no
//! credential (`tests/fixtures/recorded/qianwen-2026-11-16/`): the mint answers HTTP
//! 200 with `successResponse: false` and `code: "ConsoleNeedLogin"`, and the gateway
//! answers HTTP 200 with `successResponse: true`, `data.success: false` and
//! `errorCode: "BailianGateway.Login.NotLogined"`. Both are read as `unauthenticated`.
//! The success request shapes and the envelope come from the official `qianwen` CLI
//! source (`cli.qianwenai.com` flat API, `cs-data` gateway, and its parsers); the
//! window field names and the 0..1 ratio came from live captures published by other
//! implementations (`akitaonrails/ai-usagebar`, `yetone/magpie#5829`). The success
//! fixtures here are synthetic compositions of those shapes, not recorded bytes. A
//! local success capture should replace them when one exists, and any disagreement is
//! the capture's to win.
//!
//! Numeric fields are read leniently (PRD C26): a JSON string holding a number is a
//! number, and one unreadable field costs that field rather than the body.

use std::collections::HashSet;

use serde_json::{Map, Value};

use quorgi_core::domain::{
    Account, Balance, Failure, Observation, Status, Unit, Window, WindowKind,
};
use quorgi_core::normalise::{dedupe_id, percentages};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::common::{
    MAX_ERROR_CHARS, base_url_or, classify_status, describe_http_error, endpoint_url,
    failure_with_snippet, integer_value, number_value, refusal_message, status_location,
    timestamp_from_milliseconds, truncate, unavailable,
};
use crate::http::{HttpRequest, USER_AGENT};

pub mod auth;

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "qianwen";

/// Where the CLI API lives when an account does not override it.
pub const DEFAULT_BASE_URL: &str = "https://cli.qianwenai.com";

/// The console gateway the Token Plan windows are read from.
pub const CONSOLE_BASE_URL: &str = "https://cs-data.qianwenai.com";

/// One refresh per minute at most: the plan's windows move over hours and days.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 60;
/// Five minutes old data still reads as current for a window measured in hours.
pub const DEFAULT_TTL_SECS: u64 = 300;

/// The flat API every account-level call goes through.
const API_PATH: &str = "/data/v2/api.json";

/// The console gateway's shared path.
const CONSOLE_PATH: &str = "/cli/api.json";

/// The product that mints a console token from a sign-in token.
const MINT_PRODUCT: &str = "ModelStudioRegional";
/// The mint action.
const MINT_ACTION: &str = "GenerateCLIAccessToken";
/// The mint API version.
const MINT_VERSION: &str = "2026-02-10";
/// The billing product that answers the pay-as-you-go balance.
const BILLING_PRODUCT: &str = "BssOpenAPI-V3";
/// The balance action.
const BALANCE_ACTION: &str = "GetFundAccountAvailableAmount";

/// The personal Token Plan usage API the console gateway dispatches to.
const USAGE_API: &str = "zeldaHttp.apikeyMgr./tokenplan/personal/api/v2/usage";

/// The console context the gateway expects for this platform.
const CONSOLE_SITE: &str = "QIANWENAI";
/// The region these calls are bound to.
const REGION: &str = "cn-beijing";

/// The `options` keys this adapter reads.
pub const OPTIONS: &[&str] = &["base_url"];

/// The endpoint paths this adapter asks at, on their two hosts.
pub const ENDPOINT_PATHS: &[&str] = &[API_PATH, CONSOLE_PATH];

/// The five-hour window's length.
const FIVE_HOUR_SECS: u64 = 5 * 3_600;
/// The weekly window's length.
const WEEK_SECS: u64 = 7 * 86_400;

/// One attempt's quoted body. Short on purpose: the message cap is shared.
const SNIPPET_CHARS: usize = 120;

/// Fetches and normalises one account: provider data, or the failure that explains it.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    // The adapter that needs a token is the one that says so; core deliberately
    // accepts `kind = "none"` as a legitimate credential.
    let Some(token) = ctx.credential.access_token.as_deref() else {
        return Err(Failure::misconfigured(format!(
            "the qianwen provider needs an access token; run `quorgi auth login {}` or log in with the qianwen CLI, and this account has none",
            account.id
        )));
    };

    let redactor = Redactor::new().with_secret(token.to_owned());
    let base = base_url_or(account, DEFAULT_BASE_URL);

    let console_token = mint_console_token(&base, token, ctx, &redactor)?;
    let windows = fetch_windows(&console_token, ctx, &redactor)?;
    let balances = fetch_balance(&base, token, ctx, &redactor)
        .into_iter()
        .collect();

    Ok(Observation {
        // This endpoint sends no plan name; the subscription endpoint is not asked.
        plan: None,
        windows,
        balances,
        ..Observation::default()
    })
}

/// One minted console token, or the failure the mint answered with.
fn mint_console_token(
    base: &str,
    token: &str,
    ctx: &FetchContext<'_>,
    redactor: &Redactor,
) -> Result<String, Failure> {
    let body = serde_json::json!({
        "product": MINT_PRODUCT,
        "action": MINT_ACTION,
        "version": MINT_VERSION,
        "region": REGION,
        "params": {},
    })
    .to_string();

    let request = HttpRequest::post(endpoint_url(base, API_PATH), body)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("User-Agent", USER_AGENT);

    let response = ctx
        .http
        .execute(&request)
        .map_err(|error| unavailable(describe_http_error(&error, redactor, MAX_ERROR_CHARS)))?;

    if !(200..300).contains(&response.status) {
        return Err(provider_failure(response.status, &response.body, redactor));
    }

    let parsed: Value = serde_json::from_slice(&response.body).map_err(|_| {
        unavailable(format!(
            "provider returned HTTP {} with malformed JSON",
            response.status
        ))
    })?;

    if let Some(failure) = envelope_failure(&parsed, redactor) {
        return Err(failure);
    }

    token_field(&parsed, "cliAccessToken").ok_or_else(|| {
        unavailable(format!(
            "provider returned HTTP {} without a console access token",
            response.status
        ))
    })
}

/// The Token Plan windows, or the failure the gateway answered with.
fn fetch_windows(
    console_token: &str,
    ctx: &FetchContext<'_>,
    redactor: &Redactor,
) -> Result<Vec<Window>, Failure> {
    let usage_url = format!(
        "{CONSOLE_BASE_URL}{CONSOLE_PATH}?action=BroadScopeAspnGateway&product=sfm_bailian&api={}",
        USAGE_API.replace('/', "%2F")
    );

    let params = serde_json::json!({
        "Api": USAGE_API,
        "V": "1.0",
        "Data": {
            "cornerstoneParam": {
                "protocol": "V2",
                "console": "ONE_CONSOLE",
                "productCode": "p_efm",
                "switchUserType": 3,
                "consoleSite": CONSOLE_SITE,
            }
        }
    });
    let body = format!(
        "params={}&region={}",
        form_encode(&params.to_string()),
        form_encode(REGION)
    );

    let request = HttpRequest::post(usage_url, body)
        .header("Authorization", format!("Bearer {console_token}"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("User-Agent", USER_AGENT);

    let response = ctx
        .http
        .execute(&request)
        .map_err(|error| unavailable(describe_http_error(&error, redactor, MAX_ERROR_CHARS)))?;

    if !(200..300).contains(&response.status) {
        return Err(provider_failure(response.status, &response.body, redactor));
    }

    let parsed: Value = serde_json::from_slice(&response.body).map_err(|_| {
        unavailable(format!(
            "provider returned HTTP {} with malformed JSON",
            response.status
        ))
    })?;

    if let Some(failure) = envelope_failure(&parsed, redactor) {
        return Err(failure);
    }

    let Some(payload) = find_usage_object(&parsed) else {
        return Err(unavailable(format!(
            "provider returned HTTP {} without a Token Plan window",
            response.status
        )));
    };

    Ok(windows_from(payload))
}

/// The pay-as-you-go balance, or nothing at all.
///
/// A balance call that fails — transport, non-2xx, a failure envelope, malformed JSON,
/// no amount — leaves the observation without a balance. It never costs the windows.
fn fetch_balance(
    base: &str,
    token: &str,
    ctx: &FetchContext<'_>,
    redactor: &Redactor,
) -> Option<Balance> {
    let body = serde_json::json!({
        "product": BILLING_PRODUCT,
        "action": BALANCE_ACTION,
        "region": REGION,
        "params": {},
    })
    .to_string();

    let request = HttpRequest::post(endpoint_url(base, API_PATH), body)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("User-Agent", USER_AGENT);

    let response = ctx.http.execute(&request).ok()?;
    if !(200..300).contains(&response.status) {
        return None;
    }

    let parsed: Value = serde_json::from_slice(&response.body).ok()?;
    if envelope_failure(&parsed, redactor).is_some() {
        return None;
    }

    balance_from(&parsed)
}

/// The balance a billing answer states, with the currency the body names.
fn balance_from(parsed: &Value) -> Option<Balance> {
    let object = find_object_with(parsed, "AvailableAmount")?;
    let value = number_value(object.get("AvailableAmount")?)?;
    let currency = object
        .get("Currency")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|currency| !currency.is_empty())
        .unwrap_or("CNY")
        .to_ascii_uppercase();

    Some(Balance {
        value,
        unit: Unit::Usd { currency },
    })
}

/// The first object carrying `key`, depth-first through arrays and maps.
fn find_object_with<'a>(value: &'a Value, key: &str) -> Option<&'a Map<String, Value>> {
    match value {
        Value::Object(map) => {
            if map.contains_key(key) {
                return Some(map);
            }
            map.values().find_map(|value| find_object_with(value, key))
        }
        Value::Array(items) => items.iter().find_map(|value| find_object_with(value, key)),
        _ => None,
    }
}

/// The first object carrying any usage-ratio field.
///
/// The gateway wraps its payload in two envelopes, and the depth has changed between
/// captures. Looking for the fields themselves survives a wrapper change; looking for
/// a fixed pointer would not.
fn find_usage_object(value: &Value) -> Option<&Value> {
    const RATIOS: [&str; 3] = [
        "per5HourPercentage",
        "per1WeekPercentage",
        "per1MonthPercentage",
    ];

    match value {
        Value::Object(map) => {
            if RATIOS.iter().any(|key| map.contains_key(*key)) {
                return Some(value);
            }
            map.values().find_map(find_usage_object)
        }
        Value::Array(items) => items.iter().find_map(find_usage_object),
        _ => None,
    }
}

/// The windows one usage payload reports, in the order the platform lists them.
fn windows_from(payload: &Value) -> Vec<Window> {
    let mut used_ids = HashSet::new();

    [
        Span {
            ratio: "per5HourPercentage",
            reset: "per5HourResetTime",
            id: "5h",
            name: "5-hour",
            duration_secs: Some(FIVE_HOUR_SECS),
        },
        Span {
            ratio: "per1WeekPercentage",
            reset: "per1WeekResetTime",
            id: "7d",
            name: "Weekly",
            duration_secs: Some(WEEK_SECS),
        },
        Span {
            ratio: "per1MonthPercentage",
            reset: "per1MonthResetTime",
            id: "monthly",
            name: "Monthly",
            // A subscription month is not a fixed length; the body states the reset,
            // not the span, so no duration is invented.
            duration_secs: None,
        },
    ]
    .into_iter()
    .filter_map(|span| span.window(payload, &mut used_ids))
    .collect()
}

/// One of the platform's three spans and the fields it is read from.
#[derive(Debug, Clone, Copy)]
struct Span {
    ratio: &'static str,
    reset: &'static str,
    id: &'static str,
    name: &'static str,
    duration_secs: Option<u64>,
}

impl Span {
    /// The window this span describes, or `None` when the ratio is absent or unreadable.
    fn window(self, payload: &Value, used_ids: &mut HashSet<String>) -> Option<Window> {
        let ratio = number_value(payload.get(self.ratio)?)?;
        // The field is a used ratio in 0..1. A value outside that range is a changed
        // contract; rescaling it would turn 42 into 4200%, so it is dropped.
        let used_percent = (0.0..=1.0).contains(&ratio).then_some(ratio * 100.0)?;
        let (used_percent, remaining_percent) = percentages(Some(used_percent), None, None);

        let resets_at = payload
            .get(self.reset)
            .and_then(integer_value)
            .and_then(timestamp_from_milliseconds);

        Some(Window {
            id: dedupe_id(self.id.to_string(), used_ids),
            name: self.name.to_string(),
            // No window is marked: the coordinator promotes the shortest (C30).
            primary: false,
            kind: WindowKind::Recurring,
            duration_secs: self.duration_secs,
            anchor: None,
            starts_at: None,
            resets_at,
            expires_at: None,
            used: None,
            limit: None,
            remaining: None,
            used_percent,
            remaining_percent,
        })
    }
}

/// The failure a 200 body's envelope states, if it states one.
///
/// The platform uses several envelopes: a flat API answer (`successResponse`, `code`),
/// a gateway answer (`data.success`, `data.errorCode`), and a business answer nested
/// below `DataV2`. A refusal is recognised at any of them; the sign-in wording is the
/// platform's own `NotLogined`, which is the one a person can fix by running the CLI.
fn envelope_failure(parsed: &Value, redactor: &Redactor) -> Option<Failure> {
    let mut signals: Vec<String> = Vec::new();

    if let Some(false) = parsed.get("successResponse").and_then(Value::as_bool) {
        signals.push(signal_text(parsed));
    }
    if let Some(code) = parsed.get("code").and_then(scalar_text)
        && !code.trim().is_empty()
        && code != "200"
        && code != "0"
    {
        signals.push(format!("code {code}"));
    }
    if let Some(false) = parsed.get("success").and_then(Value::as_bool) {
        signals.push(signal_text(parsed));
    }

    if let Some(data) = parsed.get("data") {
        if let Some(false) = data.get("success").and_then(Value::as_bool) {
            signals.push(signal_text(data));
        }
        if let Some(error) = data.get("errorCode").and_then(scalar_text)
            && !error.trim().is_empty()
        {
            signals.push(error);
        }
    }

    if let Some(gateway) = parsed.pointer("/data/DataV2") {
        if let Some(false) = gateway.get("success").and_then(Value::as_bool) {
            signals.push(signal_text(gateway));
        }
        if let Some(ret) = gateway
            .get("ret")
            .and_then(Value::as_array)
            .and_then(|ret| ret.first())
            .and_then(Value::as_str)
            && !ret.trim().is_empty()
            && !ret.starts_with("SUCCESS::")
        {
            signals.push(ret.to_string());
        }
    }

    if let Some(business) = parsed
        .pointer("/data/DataV2/data")
        .and_then(Value::as_object)
    {
        if let Some(false) = business.get("success").and_then(Value::as_bool) {
            signals.push(signal_text(&Value::Object(business.clone())));
        }
        if let Some(code) = business.get("code").and_then(scalar_text)
            && code != "SUCCESS"
            && code != "200"
            && code != "0"
        {
            signals.push(format!("code {code}"));
        }
        if let Some(error) = business.get("errorCode").and_then(scalar_text)
            && !error.trim().is_empty()
        {
            signals.push(error);
        }
    }

    if signals.is_empty() {
        return None;
    }

    let text = signals.join("; ");
    let lower = text.to_ascii_lowercase();
    let login_required = lower.contains("notlogined")
        || lower.contains("not login")
        || lower.contains("not logged in")
        || lower.contains("consoleneedlogin")
        || lower.contains("need to log in")
        || lower.contains("login required")
        || lower.contains("auth required");
    let status = if login_required {
        Status::Unauthenticated
    } else if lower.contains("throttl") || lower.contains("rate limit") {
        Status::RateLimited
    } else {
        Status::Unavailable
    };

    let message = match status {
        Status::Unauthenticated => {
            "provider rejected the Qianwen session; run `quorgi auth login` for this account (or `qianwen auth login`) and refresh"
                .to_string()
        }
        Status::RateLimited => "provider rate limited the request".to_string(),
        _ => format!("provider reported a failure: {text}"),
    };

    Some(Failure {
        status,
        message: truncate(&redactor.redact(&message), MAX_ERROR_CHARS),
    })
}

/// A failure object's own words, for the one-line signal it contributes.
fn signal_text(object: &Value) -> String {
    for key in ["errorCode", "code", "message", "msg"] {
        if let Some(text) = object.get(key).and_then(scalar_text) {
            return text;
        }
    }
    "success: false".to_string()
}

/// A scalar as the text a diagnostic quotes.
fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.trim().to_string()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
}

/// A named string field anywhere a response may put it.
///
/// The flat API answers `{data: {cliAccessToken}}`; a wrapper that adds a level must
/// not cost the token. The field name is specific enough to be found by name.
fn token_field(parsed: &Value, field: &str) -> Option<String> {
    fn walk(value: &Value, field: &str) -> Option<String> {
        match value {
            Value::Object(map) => {
                if let Some(Value::String(text)) = map.get(field) {
                    let text = text.trim();
                    if !text.is_empty() {
                        return Some(text.to_string());
                    }
                }
                map.values().find_map(|value| walk(value, field))
            }
            Value::Array(items) => items.iter().find_map(|value| walk(value, field)),
            _ => None,
        }
    }

    walk(parsed, field)
}

/// What a non-2xx answer means, and the short redacted snippet that explains it.
fn provider_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let kind = classify_status(status, true);
    let text = String::from_utf8_lossy(body);
    let mut message = refusal_message(kind, "the access token", &status_location(status, None));
    if kind == Status::Unauthenticated {
        message.push_str(
            "; run `quorgi auth login` for this account (or `qianwen auth login`) and refresh",
        );
    }

    failure_with_snippet(
        kind,
        message,
        &text,
        redactor,
        SNIPPET_CHARS,
        MAX_ERROR_CHARS,
    )
}

/// `application/x-www-form-urlencoded` encoding for the two fields the gateway form
/// carries. The WHATWG serializer leaves letters, digits, `-._*` unescaped and writes
/// a space as `+`; everything else is a percent triplet.
fn form_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        CONSOLE_BASE_URL, CONSOLE_PATH, DEFAULT_BASE_URL, USAGE_API, balance_from,
        envelope_failure, find_usage_object, form_encode, windows_from,
    };
    use quorgi_core::domain::{Status, Unit};
    use quorgi_core::redact::Redactor;
    use serde_json::json;

    #[test]
    fn the_two_hosts_are_where_the_contract_puts_them() {
        assert_eq!(DEFAULT_BASE_URL, "https://cli.qianwenai.com");
        assert_eq!(CONSOLE_BASE_URL, "https://cs-data.qianwenai.com");
        assert_eq!(CONSOLE_PATH, "/cli/api.json");
    }

    #[test]
    fn the_usage_api_is_slash_encoded_into_the_gateway_path() {
        let encoded = USAGE_API.replace('/', "%2F");
        assert_eq!(
            encoded,
            "zeldaHttp.apikeyMgr.%2Ftokenplan%2Fpersonal%2Fapi%2Fv2%2Fusage"
        );
    }

    #[test]
    fn ratios_become_windows_with_the_reset_the_body_states() {
        let payload = json!({
            "per5HourPercentage": 0.5,
            "per5HourResetTime": 1_789_200_000_000_i64,
            "per1WeekPercentage": 0.25,
            "per1WeekResetTime": 1_789_600_000_000_i64,
            "per1MonthPercentage": 0.1,
            "per1MonthResetTime": 1_794_067_200_000_i64,
        });

        let windows = windows_from(&payload);

        assert_eq!(
            windows.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
            vec!["5h", "7d", "monthly"]
        );
        assert_eq!(windows[0].name, "5-hour");
        assert_eq!(windows[0].duration_secs, Some(18_000));
        assert_eq!(windows[0].used_percent, Some(50.0));
        assert_eq!(windows[0].remaining_percent, Some(50.0));
        assert_eq!(
            windows[0].resets_at.map(|t| t.as_millisecond()),
            Some(1_789_200_000_000)
        );
        assert_eq!(windows[1].used_percent, Some(25.0));
        assert_eq!(windows[1].duration_secs, Some(604_800));
        assert_eq!(windows[2].used_percent, Some(10.0));
        assert_eq!(
            windows[2].duration_secs, None,
            "a subscription month is not a fixed 30 days"
        );
    }

    #[test]
    fn a_window_the_plan_does_not_have_is_absent_not_zero() {
        let payload = json!({"per1WeekPercentage": 0.0, "per1WeekResetTime": 0});

        let windows = windows_from(&payload);

        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].id, "7d");
        assert_eq!(windows[0].used_percent, Some(0.0));
        assert_eq!(windows[0].remaining_percent, Some(100.0));
        assert_eq!(windows[0].resets_at, None, "zero is not an instant");
    }

    #[test]
    fn a_ratio_outside_the_contract_is_dropped_rather_than_rescaled() {
        let payload = json!({
            "per5HourPercentage": 42,
            "per1WeekPercentage": -1,
            "per1MonthPercentage": 0.4,
        });

        let windows = windows_from(&payload);

        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].id, "monthly");
    }

    #[test]
    fn a_string_ratio_is_read_like_a_number() {
        let payload = json!({"per1WeekPercentage": "0.75"});

        let windows = windows_from(&payload);

        assert_eq!(windows[0].used_percent, Some(75.0));
    }

    #[test]
    fn the_payload_is_found_under_the_double_envelope() {
        let parsed = json!({
            "code": "200",
            "data": {
                "success": true,
                "DataV2": {
                    "ret": ["SUCCESS::ok"],
                    "data": {
                        "code": "SUCCESS",
                        "success": true,
                        "data": {"per1MonthPercentage": 0.4},
                    }
                }
            },
            "successResponse": true,
        });

        assert_eq!(
            find_usage_object(&parsed).and_then(|p| p.get("per1MonthPercentage")),
            Some(&json!(0.4))
        );
    }

    #[test]
    fn a_balance_keeps_the_currency_and_a_negative_amount() {
        let parsed = json!({
            "code": "200",
            "data": {"AvailableAmount": "-12.50", "Currency": "cny"},
            "successResponse": true,
        });

        let balance = balance_from(&parsed).expect("a stated amount is a balance");

        assert_eq!(balance.value, -12.5);
        assert_eq!(
            balance.unit,
            Unit::Usd {
                currency: "CNY".to_string()
            }
        );
    }

    #[test]
    fn an_absent_currency_defaults_to_cny() {
        let parsed = json!({"data": {"AvailableAmount": "0.00"}});

        let balance = balance_from(&parsed).expect("a zero amount is a balance");

        assert_eq!(balance.value, 0.0);
        assert_eq!(
            balance.unit,
            Unit::Usd {
                currency: "CNY".to_string()
            }
        );
    }

    #[test]
    fn form_values_encode_the_json_the_way_the_gateway_expects() {
        assert_eq!(
            form_encode(r#"{"Api":"a/b","V":"1.0"}"#),
            "%7B%22Api%22%3A%22a%2Fb%22%2C%22V%22%3A%221.0%22%7D"
        );
        assert_eq!(form_encode("cn beijing"), "cn+beijing");
    }

    #[test]
    fn an_empty_error_code_on_a_successful_body_is_not_a_failure() {
        // The live gateway sends `"errorCode": ""` and `"errorMsg": ""` beside
        // `"success": true`. Treating the empty string as a signal turned a good
        // answer into `unavailable` with an empty detail.
        let parsed = json!({
            "code": "200",
            "data": {
                "success": true,
                "httpStatus": 200,
                "errorCode": "",
                "errorMsg": "",
                "DataV2": {
                    "ret": ["SUCCESS::接口调用成功"],
                    "data": {
                        "code": "SUCCESS",
                        "success": true,
                        "data": {"per1MonthPercentage": 0.0}
                    }
                }
            },
            "successResponse": true,
        });

        assert!(envelope_failure(&parsed, &Redactor::new()).is_none());
    }

    #[test]
    fn the_live_needs_login_code_is_unauthenticated() {
        // Captured from the mint endpoint on 2026-11-16 with no credential. The body
        // is HTTP 200 and says ConsoleNeedLogin rather than NotLogined, which the
        // first classifier missed.
        let parsed = json!({
            "code": "ConsoleNeedLogin",
            "message": "You need to log in.",
            "successResponse": false,
        });

        let failure = envelope_failure(&parsed, &Redactor::new()).expect("a refusal");

        assert_eq!(failure.status, Status::Unauthenticated);
        assert!(
            failure.message.contains("qianwen auth login"),
            "{}",
            failure.message
        );
    }
}
