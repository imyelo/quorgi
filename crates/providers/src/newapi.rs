//! The NewAPI adapter: two GETs per refresh, one prepaid balance, no windows.
//!
//! NewAPI (`QuantumNous/new-api`) is a self-hosted gateway, so one provider has as
//! many accounts as the owner runs sites. Each account names its own site in
//! `options.base_url`, and that URL is the only address anything is asked at: two
//! accounts share the code path and nothing else, which is what keeps two sites from
//! answering for each other.
//!
//! One refresh issues two GETs. `{base}/api/user/self` is authenticated and carries
//! the account's remaining `quota`; `{base}/api/status` is public and carries
//! `quota_per_unit`, the number of quota units one unit of money buys, plus the
//! currency where the site names one. The balance is the quotient. The second call is
//! not optional while a money figure is what the refresh exists to produce: without a
//! divisor the quota is a count of nothing in particular, and reporting it as a
//! balance would be an invented conversion. Either call failing fails this account's
//! refresh and no other — nothing is shared between accounts here.
//!
//! Authorisation is `Authorization: Bearer <key>`, plus `New-Api-User: <user id>` when
//! this account knows one. The key is the credential core resolved; the user id is the
//! account's `options.user_id` when it sets one, else the credential's `account_id` (a
//! site's `auth.json` records it). The header stays optional because its necessity is
//! not established in either direction: upstream NewAPI reads it on `/api/user/self`,
//! some deployments do not, and a site can refuse a valid key identically with or
//! without it. So the adapter sends the header when it has an id and asks anyway when
//! it does not — a missing key alone is `misconfigured` and costs no request.
//!
//! NewAPI reports usage as a balance and nothing else, so `windows` is always empty.
//! A window derived from a quota would be quorgi's arithmetic, not the provider's
//! answer.
//!
//! # Failure classification
//!
//! NewAPI answers HTTP 200 with its own failure envelope (`success: false` plus a
//! `message`), so the status code alone cannot decide. A refused body is classified by
//! what its message says — `无权`, `未登录`, `令牌无效` and their English equivalents
//! are `unauthenticated`, rate-limit wording is `rate_limited` — and only a message
//! that says nothing falls back to the HTTP status: 401 and 403 are the credential's
//! or the user id's fault, 429 is the provider asking for less traffic, and
//! everything else — 5xx, a transport error, a timeout, a malformed success body — is
//! `unavailable`.
//!
//! An `unauthenticated` refusal is the one case the header can explain, so when no user
//! id was configured the message ends with a hint that the site may require
//! `options.user_id`. With an id configured the refusal says nothing about the header,
//! and with any other kind of failure the hint would misdirect: only the auth family
//! gets it.
//!
//! # What is known and what is inferred
//!
//! Confident, from the PRD and NewAPI's public protocol: the two paths, the `Bearer`
//! key, `quota / quota_per_unit`, `quota_per_unit` counting quota units per US dollar,
//! the `success: false` envelope under HTTP 200, and that a site has no windows.
//!
//! Inferred from public documentation and other clients rather than from a capture:
//! whether the payload sits under `data` or at the root (both are read), which field
//! names the currency (`currency` / `currency_code`; USD when the site sends none,
//! which is the denomination `quota_per_unit` is defined in), whether a site wants
//! `New-Api-User` at all (so it is optional), and the exact error wording the
//! classifier matches. Every fixture is synthetic and says so; the ticket's live-smoke
//! item lists what a real site should confirm.
//!
//! Numeric fields are read leniently (PRD C26): a JSON string holding a number is a
//! number, and one unreadable value becomes unknown rather than failing the body.

use serde::Deserialize;
use serde_json::{Map, Value};
use toml_edit::Value as TomlValue;

use quorgi_core::domain::{Account, Balance, Failure, Observation, Status, Unit};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::common::{
    MAX_ERROR_CHARS, base_url_override, describe_http_error, failure_with_snippet, known_status,
    lenient_bool, lenient_number, lenient_text, number_value, refusal_message, status_location,
    truncate, unavailable,
};
use crate::http::{HttpClient, HttpRequest, USER_AGENT};

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "newapi";

/// One refresh per ten minutes at most.
///
/// A prepaid balance moves only when the account spends, and no surface shows it
/// finer than a currency amount. Ten minutes still answers an explicit `get` after a
/// burst while bounding the worst case at two requests per account per ten minutes.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 600;

/// Data older than thirty minutes is reported as stale.
///
/// Three times the interval floor: a balance half an hour old is still the number a
/// person acts on for a prepaid site, and a longer ttl would keep a top-up from
/// appearing after a manual refresh.
pub const DEFAULT_TTL_SECS: u64 = 1_800;

/// The authenticated account record: the balance lives here.
const SELF_PATH: &str = "/api/user/self";
/// The public site status: the divisor and the currency come from here.
const STATUS_PATH: &str = "/api/status";
/// The header NewAPI expects the numeric user id in, when the account has one.
const USER_ID_HEADER: &str = "New-Api-User";
/// What a refusal says when the header above could not have been sent.
const USER_ID_HINT: &str = "; this site may require options.user_id";
/// The currency `quota_per_unit` is denominated in by NewAPI's own definition.
const DEFAULT_CURRENCY: &str = "USD";

/// The wording that means the credential or the user id was not accepted.
const UNAUTHENTICATED_MARKERS: &[&str] = &[
    "无权",
    "未登录",
    "令牌无效",
    "无效的令牌",
    "令牌已过期",
    "令牌过期",
    "unauthorized",
    "unauthenticated",
    "invalid token",
    "invalid access token",
    "access token",
    "token is invalid",
    "not logged in",
    "no permission",
    "forbidden",
    "new-api-user",
];

/// The wording that means the site wants less traffic.
const RATE_LIMIT_MARKERS: &[&str] = &[
    "频繁",
    "频率",
    "rate limit",
    "rate-limit",
    "too many requests",
    "too many request",
];

/// Fetches and normalises one account: provider data, or the failure that explains it.
///
/// This is the refresh unit: it issues exactly two requests when it succeeds, one
/// when the account record already refused. The adapter knows nothing about a
/// previous snapshot; the caller merges.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    let base = base_url(account)?;
    let key = api_key(ctx)?;
    // Optional, and deliberately not a precondition: see the module docs.
    let user_id = user_id(account, ctx);
    let redactor = Redactor::new().with_secret(key.to_owned());

    let record = get(
        ctx.http,
        &signed_get(&endpoint_url(&base, SELF_PATH), key, user_id.as_deref()),
        &redactor,
    )
    .map_err(|failure| with_user_id_hint(failure, user_id.as_deref()))?;

    let Some(quota) = record.number(&["quota"]) else {
        return Err(unavailable(
            "the provider's account endpoint reported no quota, so there is no balance",
        ));
    };

    let site = get(
        ctx.http,
        &public_get(&endpoint_url(&base, STATUS_PATH)),
        &redactor,
    )?;

    // A divisor that is absent, zero or negative cannot turn quota into money. The
    // wrapper type would require a currency for a number nobody can convert, so this
    // is a failure with the field named rather than a balance quorgi made up.
    let Some(per_unit) = site
        .number(&["quota_per_unit"])
        .filter(|value| *value > 0.0)
    else {
        return Err(unavailable(
            "the provider's status endpoint reported no usable quota_per_unit, so its quota cannot be converted to money",
        ));
    };

    let value = quota / per_unit;
    // `f64` can overflow into infinity, and a snapshot holding one is a snapshot
    // serde_json refuses to write. The site's numbers are nonsense at that magnitude;
    // say so instead of storing a value no reader could use.
    if !value.is_finite() {
        return Err(unavailable(format!(
            "the provider's quota of {quota} is not convertible to a finite balance at {per_unit} per unit"
        )));
    }

    let currency = site
        .text(&["currency", "currency_code", "currencyCode"])
        .unwrap_or_else(|| DEFAULT_CURRENCY.to_string());

    Ok(Observation {
        // NewAPI reports no plan name on this endpoint, and a billing group is not a
        // plan: nothing is promoted into the field.
        plan: None,
        windows: Vec::new(),
        balances: vec![Balance {
            value,
            unit: Unit::Usd { currency },
        }],
        reset_cards: None,
        // The body carries no observation time of its own; `observed_at` is the moment
        // quorgi read the answer.
        source_time: None,
    })
}

/// The base URL an account names. Unlike other providers there is no default: a
/// self-hosted site has no canonical address, so a missing one is `misconfigured`.
fn base_url(account: &Account) -> Result<String, Failure> {
    let Some(base) = base_url_override(account) else {
        return Err(Failure::misconfigured(
            "the newapi provider needs a base_url naming its site, and this account declares none",
        ));
    };
    Ok(base.trim_end_matches('/').to_string())
}

/// The key core resolved, or the failure that says the account declared none.
fn api_key<'a>(ctx: &'a FetchContext<'_>) -> Result<&'a str, Failure> {
    ctx.credential
        .access_token
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .ok_or_else(|| {
            Failure::misconfigured(
                "the newapi provider needs an API key, and this account declares none",
            )
        })
}

/// The numeric user NewAPI wants in [`USER_ID_HEADER`], when this account knows one.
///
/// The account's own option wins: it is the value written for this site, while a
/// credential file may be shared. A credential that records an account id is the
/// fallback, so a file-based credential needs no second copy of the number. Neither is
/// a requirement: a site that never reads the header must not cost the account its
/// refresh.
fn user_id(account: &Account, ctx: &FetchContext<'_>) -> Option<String> {
    option_text(account, "user_id").or_else(|| {
        ctx.credential
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    })
}

/// A refusal of the account record, with the hint the missing header earns.
///
/// Only `unauthenticated` answers the question the hint is about: a rate limit, a 5xx
/// or a bad body would send a person to a config option that cannot fix them. The hint
/// is appended after the message has been capped at the room it leaves, so the cap
/// holds and the hint itself is never the part that gets cut.
fn with_user_id_hint(mut failure: Failure, user_id: Option<&str>) -> Failure {
    if user_id.is_some() || failure.status != Status::Unauthenticated {
        return failure;
    }

    let room = MAX_ERROR_CHARS.saturating_sub(USER_ID_HINT.chars().count());
    let message = truncate(&failure.message, room);
    failure.message = format!("{message}{USER_ID_HINT}");
    failure
}

/// One string option, accepting a TOML integer as its decimal form so `user_id = 1`
/// and `user_id = "1"` mean the same thing.
fn option_text(account: &Account, name: &str) -> Option<String> {
    let text = match account.options.get(name)?.as_value()? {
        TomlValue::String(value) => value.value().trim().to_string(),
        TomlValue::Integer(value) => value.value().to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

/// One endpoint of one site. A base that already ends in `/api` names the prefix and
/// is not extended by a second one; a trailing slash is not doubled.
fn endpoint_url(base: &str, path: &str) -> String {
    let base = base.trim_end_matches('/');
    match base.strip_suffix("/api") {
        Some(root) => format!("{root}{path}"),
        None => format!("{base}{path}"),
    }
}

/// The authenticated GET: the key as a bearer token, and the site's user id when one
/// was configured. No header is sent for a site that never asked for one.
fn signed_get(url: &str, key: &str, user_id: Option<&str>) -> HttpRequest {
    let request = HttpRequest::get(url)
        .header("Authorization", format!("Bearer {key}"))
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT);

    match user_id {
        Some(user_id) => request.header(USER_ID_HEADER, user_id),
        None => request,
    }
}

/// The public GET. `/api/status` needs no credential, so none travels with it: the
/// key is not sent to an endpoint that does not check it.
fn public_get(url: &str) -> HttpRequest {
    HttpRequest::get(url)
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT)
}

/// One GET, parsed: the provider's answer, or the failure it contains.
fn get(
    http: &dyn HttpClient,
    request: &HttpRequest,
    redactor: &Redactor,
) -> Result<Envelope, Failure> {
    let response = match http.execute(request) {
        Ok(response) => response,
        Err(error) => {
            return Err(unavailable(describe_http_error(
                &error,
                redactor,
                MAX_ERROR_CHARS,
            )));
        }
    };

    let parsed = serde_json::from_slice::<Envelope>(&response.body).ok();
    if let Some(failure) = refusal(response.status, parsed.as_ref(), &response.body, redactor) {
        return Err(failure);
    }

    parsed.ok_or_else(|| {
        unavailable(format!(
            "provider returned HTTP {} with malformed JSON",
            response.status
        ))
    })
}

// --- Envelope -----------------------------------------------------------------

/// The response envelope. Only the fields quorgi acts on are named; `data` and every
/// unwrapped field stay as JSON values so one unexpected shape cannot fail the body.
#[derive(Debug, Default, Deserialize)]
struct Envelope {
    /// NewAPI's own verdict on the request, sometimes under HTTP 200.
    #[serde(default, deserialize_with = "lenient_bool")]
    success: Option<bool>,
    /// The provider's own explanation for a refused request.
    #[serde(default, alias = "msg", deserialize_with = "lenient_text")]
    message: Option<String>,
    /// A status written into the body; 4xx and up is a refusal, like the HTTP one.
    #[serde(default, deserialize_with = "lenient_number")]
    code: Option<f64>,
    /// The payload NewAPI wraps its answers in.
    #[serde(default)]
    data: Option<Value>,
    /// The fields it did not wrap. Read so a body without `data` still works.
    #[serde(flatten)]
    root: Map<String, Value>,
}

impl Envelope {
    fn message(&self) -> Option<&str> {
        self.message
            .as_deref()
            .map(str::trim)
            .filter(|message| !message.is_empty())
    }

    fn code(&self) -> Option<f64> {
        self.code.filter(|code| code.is_finite())
    }

    /// A field the answer carries, under `data` when it wraps one, else at the root.
    fn field(&self, names: &[&str]) -> Option<&Value> {
        let wrapped = self
            .data
            .as_ref()
            .and_then(|data| names.iter().find_map(|name| data.get(*name)));

        wrapped.or_else(|| names.iter().find_map(|name| self.root.get(*name)))
    }

    /// A field as a number, read leniently (C26).
    fn number(&self, names: &[&str]) -> Option<f64> {
        self.field(names).and_then(number_value)
    }

    /// A field as text. A wrong type here costs the field, not the body.
    fn text(&self, names: &[&str]) -> Option<String> {
        self.field(names).and_then(|value| match value {
            Value::String(text) => {
                let text = text.trim();
                (!text.is_empty()).then(|| text.to_string())
            }
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
    }
}

// --- Failures -----------------------------------------------------------------

/// What a refused answer means, and the short redacted snippet that explains it.
///
/// A refusal is an HTTP status outside 2xx, `success: false`, or a body code of 400
/// or more. Which kind of refusal it is comes from the provider's message first: that
/// is the only signal an HTTP 200 failure carries. `Retry-After` is deliberately not
/// read — retry timing belongs to the coordination layer, and a header must never
/// become data.
fn refusal(
    status: u16,
    parsed: Option<&Envelope>,
    body: &[u8],
    redactor: &Redactor,
) -> Option<Failure> {
    let body_code = parsed
        .and_then(Envelope::code)
        .map(|code| code.round() as i64);

    let refused = !(200..300).contains(&status)
        || parsed.is_some_and(|envelope| envelope.success == Some(false))
        || body_code.is_some_and(|code| code >= 400);

    if !refused {
        return None;
    }

    let detail = parsed
        .and_then(Envelope::message)
        .map(str::to_string)
        .or_else(|| {
            let text = String::from_utf8_lossy(body);
            (!text.trim().is_empty()).then(|| text.into_owned())
        });

    let kind = detail
        .as_deref()
        .and_then(classify_text)
        .or_else(|| known_status(status, true))
        .or_else(|| {
            body_code
                .and_then(|code| u16::try_from(code).ok())
                .and_then(|code| known_status(code, true))
        })
        .unwrap_or(Status::Unavailable);

    let message = refusal_message(
        kind,
        "the credential or the user id",
        &status_location(status, body_code),
    );

    Some(failure_with_snippet(
        kind,
        message,
        detail.as_deref().unwrap_or_default(),
        redactor,
        MAX_ERROR_CHARS / 2,
        MAX_ERROR_CHARS,
    ))
}

/// What the provider's own words say about a refusal.
fn classify_text(text: &str) -> Option<Status> {
    let text = text.to_ascii_lowercase();
    if UNAUTHENTICATED_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
    {
        return Some(Status::Unauthenticated);
    }
    if RATE_LIMIT_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
    {
        return Some(Status::RateLimited);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{ID, endpoint_url};

    #[test]
    fn the_adapter_defaults_apply_when_nothing_is_configured() {
        let defaults = crate::limits(ID, None).expect("newapi is registered");

        assert_eq!(defaults.min_interval_secs, 600);
        assert_eq!(defaults.ttl_secs, 1_800);
        assert!(
            defaults.ttl_secs >= defaults.min_interval_secs,
            "data would be stale before it may be refreshed"
        );
    }

    #[test]
    fn a_trailing_slash_is_not_doubled() {
        assert_eq!(
            endpoint_url("https://site.example.com", "/api/user/self"),
            "https://site.example.com/api/user/self"
        );
        assert_eq!(
            endpoint_url("https://site.example.com/", "/api/user/self"),
            "https://site.example.com/api/user/self"
        );
    }

    #[test]
    fn a_base_that_already_ends_in_api_is_not_extended_twice() {
        assert_eq!(
            endpoint_url("https://site.example.com/api", "/api/status"),
            "https://site.example.com/api/status"
        );
        assert_eq!(
            endpoint_url("https://site.example.com/gateway/api/", "/api/status"),
            "https://site.example.com/gateway/api/status"
        );
    }

    #[test]
    fn a_site_deployed_under_a_subpath_keeps_it() {
        assert_eq!(
            endpoint_url("https://example.com/newapi", "/api/user/self"),
            "https://example.com/newapi/api/user/self"
        );
    }
}
