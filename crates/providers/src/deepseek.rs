//! The DeepSeek adapter: one GET for a prepaid balance, and no windows at all.
//!
//! DeepSeek sells prepaid credit. An account tops up a balance and every API call
//! spends from it, so there is no plan, no window and no reset to read: one refresh is
//! one `GET https://api.deepseek.com/user/balance` with the key as a bearer token, and
//! the answer is money per currency. `options.base_url` names a mirror or a test host,
//! and the endpoint path is joined the way every adapter joins it — a base that already
//! names the path is not doubled.
//!
//! # The measured shape
//!
//! `tests/fixtures/recorded/deepseek-2026-11-16/` holds two real 401 bodies, captured
//! from this machine on 2026-11-16: one answered a request with no credential, the
//! other a request with a deliberately invalid key. Both are the provider's error
//! envelope at the root — `error.message`, `error.type`, `error.param`, `error.code` —
//! with `type` reading `authentication_error`. The message quotes a request id, and
//! the invalid-key body quotes the key the service saw, masked (`****alid`). The
//! redactor still takes the real token: a provider's masking is not a promise this
//! adapter relies on.
//!
//! `code` is a **string** (`invalid_request_error`), not a number. It repeats no HTTP
//! status, so `status_location` gets no body code and the location stays `HTTP 401`;
//! forcing a text field into an integer reading would be a claim the provider never
//! made.
//!
//! # The balance shape
//!
//! The success body is **documented, not captured**: there is no DeepSeek key on this
//! machine. The provider's documentation gives `is_available` and `balance_infos`,
//! where each row carries `currency`, `total_balance`, `granted_balance` and
//! `topped_up_balance`, all amounts as strings. This adapter reads:
//!
//! - `total_balance`, the one amount per currency. `granted_balance` and
//!   `topped_up_balance` are components of it — the granted credit and the money the
//!   account added — and the domain holds one figure per currency, so reading them
//!   would count the same money twice;
//! - one `Balance` per row, in the body's order. The currency is trimmed and
//!   upper-cased — `cny` and `CNY` are the same money — and a code this adapter does
//!   not know is kept, upper-cased, rather than dropped: it is the denomination of a
//!   real amount. A row with no currency or no readable `total_balance` is skipped —
//!   absent stays absent and no zero is invented; a readable `0` is a value;
//! - `is_available` is **not** a status. It says whether the balance is sufficient for
//!   more API calls, which is a verdict about spending rather than an amount. A
//!   refresh that answered the amount is `ok` whether the flag is true or false: the
//!   number is a fact about the account, and turning "spent down" into a failed
//!   refresh would hide the balance a person needs in order to top it up.
//!
//! The body carries no timestamp of its own, so `source_time` stays absent; there is
//! no window, so no reset card and no reset moment are derived from anything. This is
//! a balance-only provider, and the ledger and `get` already render one (newapi).
//!
//! # What was probed and found absent
//!
//! DeepSeek publishes no usage or quota API. `/user/usage`, `/user/billing`,
//! `/dashboard/billing/usage` and `/dashboard/billing/subscription` all answer 404 to
//! an API key. The platform's own `/api/v0/usage/...` endpoints answer only to a
//! browser session token, which is a different product from "read a key, report a
//! balance": it would mean holding a login and scraping an undocumented endpoint. So
//! nothing here reports a window, a plan or a reset.
//!
//! Numeric fields are read leniently (PRD C26): a JSON string holding a number is a
//! number, and one unreadable field costs that field rather than the body.

use serde::Deserialize;

use quorgi_core::domain::{Account, Balance, Failure, Observation, Status, Unit};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::common::{
    MAX_ERROR_CHARS, base_url_or, classify_status, describe_http_error, endpoint_url,
    failure_with_snippet, lenient_number, lenient_text, refusal_message, status_location,
    unavailable,
};
use crate::http::{HttpRequest, USER_AGENT};

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "deepseek";

/// The host every API key is answered at; the balance path is appended to it.
pub const DEFAULT_BASE_URL: &str = "https://api.deepseek.com";

/// The one endpoint an API key can read: the prepaid balance.
const BALANCE_PATH: &str = "/user/balance";

/// One refresh per five minutes at most.
///
/// A prepaid balance moves only when the account tops up or spends, so a faster floor
/// would mostly re-read the same number; five minutes still lets an explicit refresh
/// show a top-up promptly, while bounding the worst case at one request per account per
/// five minutes.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 300;

/// Data older than thirty minutes is reported as stale.
///
/// Six times the interval floor: money that moves only on a top-up or a spend reads as
/// current for half an hour. The ttl gates implicit refreshes only — an explicit
/// refresh ignores it and respects the five-minute floor — so a changed figure appears
/// at the next surface that asks.
pub const DEFAULT_TTL_SECS: u64 = 1_800;

/// The `options` keys this adapter reads.
pub const OPTIONS: &[&str] = &["base_url"];

/// The endpoint path this adapter asks at, on any configured host.
pub const ENDPOINT_PATHS: &[&str] = &[BALANCE_PATH];

/// One refusal's quoted body. Short on purpose: the failure message is 200 characters.
const SNIPPET_CHARS: usize = 120;
/// What a refusal blames: the key is the only credential this provider takes.
const SUBJECT: &str = "the API key";

/// Fetches and normalises one account: provider data, or the failure that explains it.
///
/// This is the refresh unit, and it issues exactly one request: the balance is the
/// whole of what an API key can read here.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    // DeepSeek takes an API key. Core deliberately does not decide that: the adapter
    // that needs one is the one that says so, and it says so before asking anything.
    let Some(token) = ctx.credential.access_token.as_deref() else {
        return Err(Failure::misconfigured(
            "the deepseek provider needs a credential, and this account declares none",
        ));
    };

    let redactor = Redactor::new().with_secret(token.to_owned());
    let base = base_url_or(account, DEFAULT_BASE_URL);
    let request = HttpRequest::get(endpoint_url(&base, BALANCE_PATH))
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

    let parsed: BalanceResponse = match serde_json::from_slice(&response.body) {
        Ok(parsed) => parsed,
        Err(_) => {
            return Err(unavailable(format!(
                "provider returned HTTP {} with malformed JSON",
                response.status
            )));
        }
    };

    let Some(entries) = parsed.balance_infos else {
        return Err(unavailable(format!(
            "provider returned HTTP {} without a balance list",
            response.status
        )));
    };

    Ok(Observation {
        // A balance-only provider: no plan, no window, no reset. `is_available` is a
        // verdict about spending and changes nothing here — see the module note. The
        // body names no observation time, so `source_time` stays absent and
        // `observed_at` is the moment quorgi read the answer.
        plan: None,
        windows: Vec::new(),
        balances: entries.iter().filter_map(balance_of).collect(),
        unlimited: false,
        reset_cards: None,
        source_time: None,
    })
}

/// What a non-2xx answer means, and the short redacted snippet that explains it.
///
/// A body whose `error.type` is `authentication_error` is the key's fault whatever
/// status carried it: the provider names the failure itself, and that name is more
/// specific than the code above it. A 403 is **not** grouped with 401 here — this
/// provider never said the two mean the same thing, and the shared reading keeps them
/// apart unless asked to merge them. A 429 is the provider asking for less traffic;
/// everything else, including 5xx, is the host being unavailable. `Retry-After` is
/// deliberately not read: retry timing belongs to the coordination layer, and a header
/// must never become data.
///
/// No body code is passed to `status_location`: the captured `code` is a string, and
/// this adapter does not coerce it into a number the provider never sent.
fn provider_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let error = serde_json::from_slice::<ErrorEnvelope>(body)
        .ok()
        .and_then(|envelope| envelope.error);

    let kind = match error.as_ref().and_then(|error| error.kind.as_deref()) {
        Some("authentication_error") => Status::Unauthenticated,
        _ => classify_status(status, false),
    };
    let message = refusal_message(kind, SUBJECT, &status_location(status, None));

    // The provider's own sentence is the part a person can act on. A body that is not
    // the error envelope still gets quoted, because the status alone rarely says what
    // a proxy or a gateway refused.
    let detail = error
        .as_ref()
        .and_then(|error| error.message.as_deref())
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_string)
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

/// The balance answer: the provider's spending verdict and one row per currency.
#[derive(Debug, Default, Deserialize)]
struct BalanceResponse {
    /// `None` when the body carries no list at all, which is not the same as an empty
    /// one: the first is a body this adapter cannot read, the second is an account that
    /// reports no balance right now.
    #[serde(default)]
    balance_infos: Option<Vec<BalanceInfo>>,
}

/// One currency's money: the total, and the two components it is made of.
///
/// The components are not fields here on purpose — see the module note. A field this
/// adapter does not read is not mapped at all, so a later decision that wants one has
/// to add it deliberately.
#[derive(Debug, Default, Deserialize)]
struct BalanceInfo {
    #[serde(default, deserialize_with = "lenient_text")]
    currency: Option<String>,
    #[serde(default, deserialize_with = "lenient_number")]
    total_balance: Option<f64>,
}

/// One entry as one balance, or `None` when the entry states no money.
///
/// An amount sent as a string and one sent as a JSON number are the same figure (C26).
/// An entry without a currency or without a readable total is skipped: absent stays
/// absent, and no zero is invented in its place.
fn balance_of(entry: &BalanceInfo) -> Option<Balance> {
    let value = entry.total_balance?;
    let currency = entry
        .currency
        .as_deref()
        .map(str::trim)
        .filter(|currency| !currency.is_empty())?
        .to_ascii_uppercase();

    Some(Balance {
        value,
        unit: Unit::Usd { currency },
    })
}

/// The provider's error envelope, as both captured 401 bodies send it.
#[derive(Debug, Default, Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    error: Option<ProviderError>,
}

/// The provider's own explanation of a refusal.
#[derive(Debug, Default, Deserialize)]
struct ProviderError {
    #[serde(default, deserialize_with = "lenient_text")]
    message: Option<String>,
    /// The machine-readable kind, such as `authentication_error`.
    #[serde(default, rename = "type", deserialize_with = "lenient_text")]
    kind: Option<String>,
}
