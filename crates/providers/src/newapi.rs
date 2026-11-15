//! The NewAPI adapter: two modes, one prepaid balance or none, no windows.
//!
//! NewAPI (`QuantumNous/new-api`) is a self-hosted gateway, so one provider has as
//! many accounts as the owner runs sites. Each account names its own site in
//! `options.base_url`, and that URL is the only address anything is asked at: two
//! accounts share the code path and nothing else, which is what keeps two sites from
//! answering for each other.
//!
//! # Two modes, chosen by configuration
//!
//! A NewAPI site accepts two kinds of credential and exposes two endpoints for them.
//! Which endpoint this adapter asks is `options.mode`, and never a guess about the
//! credential: a key's prefix is not a protocol, and neither is a user id.
//!
//! - **Account mode** (`options.mode = "account"`): `{base}/api/user/self` is
//!   authenticated with `Authorization: Bearer <key>` and carries the account's
//!   remaining `quota`. This endpoint wants an account access token; an `sk-…` API key
//!   is refused by it with `401 invalid access token`.
//! - **Token mode** (`options.mode = "token"`): `{base}/api/usage/token/` is
//!   authenticated with the bearer key alone and carries that key's own
//!   `total_granted` / `total_used` / `total_available`, its `unlimited_quota` flag and
//!   `expires_at`. An `sk-…` key belongs here.
//!
//! Any other value of `options.mode` is `misconfigured`, and the message repeats both
//! accepted spellings: a typo is fixable from the report alone. Nothing falls back to
//! the other mode, and nothing inspects the credential to pick one.
//!
//! `options.user_id` is not a mode switch. It is an optional `New-Api-User` header,
//! sent with the account endpoint only when the account configures it. The measurement
//! below found a site that ignores the header completely: `/api/user/self` answers the
//! same body with an access token alone and with a deliberately wrong user id. An
//! account whose site does not check the header can therefore leave it unset. The id
//! is the account's `options.user_id` when it sets one, else the credential's
//! `account_id` (a site's `auth.json` records it).
//!
//! With no `options.mode` written, the rule this adapter has always applied stands, so
//! existing accounts keep working unchanged: a known user id means account mode, and
//! none means token mode.
//!
//! When there is a number to convert, both modes then read the public
//! `{base}/api/status` for `quota_per_unit`, the number of quota units one US dollar
//! buys, plus the currency where the site names one. That call is not optional while a
//! money figure is what the refresh exists to produce: without a divisor the quota is a
//! count of nothing in particular, and reporting it as a balance would be an invented
//! conversion. Either call failing fails this account's refresh and no other — nothing
//! is shared between accounts here.
//!
//! Account mode's balance is `quota / quota_per_unit`: money the account itself holds.
//! Token mode's is `total_available / quota_per_unit`: the part of the account's money
//! that this key was granted, clamped at zero — a negative remainder is an artefact of
//! an unlimited key, not a debt — and omitted entirely when the key says it is uncapped.
//! A key is a sub-account in all but name: the account allocates it a quota, the key
//! spends from that allocation, and both figures are real balances answering different
//! questions. Which one a person wants is why the mode is configured rather than
//! detected.
//!
//! An uncapped key has no allocation of its own, so its spending falls on the account
//! balance and no quotient of it would mean anything. That is the one case where a mode
//! reports no number, and it answers in one GET because there is nothing to convert.
//!
//! Unlimited is a fact of its own, so it travels as one (`Observation::unlimited`)
//! rather than as an empty balance: "the amount is unknown" and "there is no upper
//! bound" are different answers, and a surface that shows neither is indistinguishable
//! from a refresh that fetched nothing. Token mode reads `unlimited_quota`; account
//! mode reads that flag and also NewAPI's `quota: -1`, the two spellings tokenmonitor's
//! `newapiAccountQuota` accepts.
//!
//! NewAPI reports a balance and, in token mode, one cap: the quota the account granted
//! that key. Account mode has no window at all, because money the account holds is not
//! a limit with a reset. A key's quota is: it is spent down and it can expire, so it
//! travels as an `Allowance` window with `total_used` and `total_granted` as its used
//! and limit, and the expiry the site sends. What quorgi will not do is derive a window
//! the provider never stated.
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
//! An `unauthenticated` refusal is the one case a person can fix by changing
//! configuration, so it ends with one short hint naming what the mode reads. In token
//! mode the key is the only credential there is, so a rejection means the key is wrong
//! for this site. In account mode the hint names the access token and
//! `options.user_id`, the credential and the optional header that endpoint can read.
//! Any other kind of failure gets no hint: a rate limit, a 5xx or a timeout is not
//! fixed by either.
//!
//! # What is known and what is inferred
//!
//! Confident, from the PRD and NewAPI's public protocol: the two paths, the `Bearer`
//! key, `quota / quota_per_unit` and `total_available / quota_per_unit`,
//! `quota_per_unit` counting quota units per US dollar, the `success: false` envelope
//! under HTTP 200, and that a site has no windows.
//!
//! Measured on 2026-11-14 against one live site. Token mode's body has exactly this
//! shape (`tests/fixtures/recorded/newapi-token-2026-11-14/`), an `sk-…` key is refused
//! by `/api/user/self` with `401 invalid access token`, `/api/usage/token/` accepts the
//! same key, and `/api/status` reports `quota_per_unit: 500000` with
//! `quota_display_type: USD`. A second capture from the same day
//! (`tests/fixtures/recorded/newapi-account-2026-11-14/`) is the account endpoint's
//! 200: `data` carries `quota`, `used_quota`, `request_count`, `group` and `id`, it
//! answers without a `New-Api-User` header, a wrong value for that header changes
//! nothing, and the same credential is refused by `/api/usage/token/` with `401 Invalid
//! token`. So one site hands out two mutually exclusive credentials, and its balance is
//! `21212121 / 500000 = 42.424242`.
//!
//! Inferred from public documentation and other clients rather than from a capture:
//! whether the payload sits under `data` or at the root (both are read), which field
//! names the currency (`currency` / `currency_code`; USD when the site sends none,
//! which is the denomination `quota_per_unit` is defined in), how an uncapped account
//! says so (`quota: -1`, `unlimited_quota: true`, or both; all are accepted), and the
//! exact error wording the classifier matches beyond the captured bodies. Every
//! fixture outside `recorded/` is synthetic and says so; the ticket lists what else a
//! real site should confirm.
//!
//! Numeric fields are read leniently (PRD C26): a JSON string holding a number is a
//! number, and one unreadable value becomes unknown rather than failing the body.

use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Map, Value};

use quorgi_core::domain::{
    Account, Amount, Balance, Failure, Observation, Status, Unit, Window, WindowKind,
};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::common::{
    MAX_ERROR_CHARS, base_url_override, describe_http_error, endpoint_url, failure_with_snippet,
    known_status, lenient_bool, lenient_number, lenient_text, number_value, refusal_message,
    status_location, truncate, unavailable,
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

/// The authenticated account record: the balance lives here in account mode.
const SELF_PATH: &str = "/api/user/self";
/// The authenticated key record: the balance lives here in token mode.
const TOKEN_PATH: &str = "/api/usage/token/";
/// The public site status: the divisor and the currency come from here.
const STATUS_PATH: &str = "/api/status";

/// The `options` keys this adapter reads. `mode` chooses the endpoint.
pub const OPTIONS: &[&str] = &["base_url", "mode", "user_id"];

/// The endpoint paths this adapter asks at.
///
/// A base URL that already ends with one of these is joined to the same address, not
/// extended again. A base ending in a plain `/api` is not listed: that segment is a
/// prefix, not an endpoint.
pub const ENDPOINT_PATHS: &[&str] = &[SELF_PATH, TOKEN_PATH, STATUS_PATH];
/// The header some deployments expect the numeric user id in, in account mode.
const USER_ID_HEADER: &str = "New-Api-User";
/// What an account-mode refusal adds: the endpoint reads both of these.
const ACCOUNT_HINT: &str = "; check the access token and options.user_id";
/// What a token-mode refusal adds: the key is the only credential in that mode.
const TOKEN_HINT: &str = "; check the key belongs to this site";
/// The currency `quota_per_unit` is denominated in by NewAPI's own definition.
const DEFAULT_CURRENCY: &str = "USD";
/// The two spellings `options.mode` accepts, for the failure that lists them.
const MODES: &str = "\"account\" or \"token\"";

/// Which of a site's two protocols this account's configuration selects.
///
/// The choice is made from configuration alone. An explicit `options.mode` is the
/// answer; without one, a user id means an account access token is expected and its
/// absence means the credential is an API key, the rule earlier versions applied. The
/// credential itself is never inspected: a key's prefix would turn a naming convention
/// into protocol discovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `{base}/api/user/self`: the bearer key, plus `New-Api-User` when configured.
    Account,
    /// `{base}/api/usage/token/`: the bearer key alone.
    Token,
}

impl Mode {
    /// The mode an account's options select, or the failure that says why not.
    ///
    /// `options.mode` wins whenever it is written, in either case and with surrounding
    /// whitespace ignored: it is a value a person types, not a protocol token. A value
    /// that is neither spelling is `misconfigured` and names both, because a typo must
    /// be fixable from the message rather than silently resolving to a default.
    ///
    /// With no `options.mode`, the user id decides, which is what keeps every account
    /// configured before the option existed working unchanged.
    pub fn resolve(mode: Option<&str>, user_id: Option<&str>) -> Result<Self, Failure> {
        match mode {
            Some(value) => match value.trim().to_ascii_lowercase().as_str() {
                "account" => Ok(Self::Account),
                "token" => Ok(Self::Token),
                _ => Err(Failure::misconfigured(format!(
                    "the newapi provider's options.mode must be {MODES}, and this account declares \"{value}\""
                ))),
            },
            None if user_id.is_some() => Ok(Self::Account),
            None => Ok(Self::Token),
        }
    }

    /// The authenticated endpoint this mode reads its answer from.
    fn path(self) -> &'static str {
        match self {
            Self::Account => SELF_PATH,
            Self::Token => TOKEN_PATH,
        }
    }

    /// What a refusal of that endpoint blames.
    fn subject(self) -> &'static str {
        match self {
            Self::Account => "the credential or the user id",
            Self::Token => "the API key",
        }
    }

    /// The one thing a person can change when this mode is refused.
    fn hint(self) -> &'static str {
        match self {
            Self::Account => ACCOUNT_HINT,
            Self::Token => TOKEN_HINT,
        }
    }
}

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
/// This is the refresh unit: it issues two requests when it succeeds, one when the
/// account record already refused or when the account reports itself unlimited. The
/// adapter knows nothing about a previous snapshot; the caller merges.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    let base = base_url(account)?;
    let key = api_key(ctx)?;
    let user_id = user_id(account, ctx.credential.account_id.as_deref());
    // A bad `options.mode` is answered here, before anything is sent: the request would
    // ask the wrong endpoint, and its answer would blame the credential.
    let mode = Mode::resolve(account.option_text("mode").as_deref(), user_id.as_deref())?;
    let redactor = Redactor::new().with_secret(key.to_owned());

    // The header belongs to the account endpoint: token mode sends the key alone.
    let header_id = user_id.as_deref().filter(|_| mode == Mode::Account);
    let record = get(
        ctx.http,
        &signed_get(&endpoint_url(&base, mode.path()), key, header_id),
        &redactor,
        mode.subject(),
    )
    .map_err(|failure| with_hint(failure, mode))?;

    let reading = reading(&record, mode)?;

    // "Unlimited" is an answer with no number in it, so no divisor is needed and no
    // second request is spent looking for one.
    let Reading::Balance {
        value: numerator,
        field,
    } = reading
    else {
        return Ok(Observation {
            plan: None,
            windows: Vec::new(),
            // No amount exists, and a zero would be one quorgi invented. The account's
            // one fact is carried beside the balance list instead.
            balances: Vec::new(),
            unlimited: true,
            reset_cards: None,
            source_time: None,
        });
    };

    let site = get(
        ctx.http,
        &public_get(&endpoint_url(&base, STATUS_PATH)),
        &redactor,
        "the site status request",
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

    let value = numerator / per_unit;
    // `f64` can overflow into infinity, and a snapshot holding one is a snapshot
    // serde_json refuses to write. The site's numbers are nonsense at that magnitude;
    // say so instead of storing a value no reader could use.
    if !value.is_finite() {
        return Err(unavailable(format!(
            "the provider's {field} of {numerator} is not convertible to a finite balance at {per_unit} per unit"
        )));
    }

    // A token's remainder can be negative only as the artefact of an unlimited key;
    // a debt is not something this site reports. Clamping keeps the number a person
    // acts on from being a subtraction artefact.
    let value = match mode {
        Mode::Account => value,
        Mode::Token => value.max(0.0),
    };

    let currency = site
        .text(&["currency", "currency_code", "currencyCode"])
        .unwrap_or_else(|| DEFAULT_CURRENCY.to_string());
    let unit = Unit::Usd { currency };

    // A key's quota is a cap the provider states, so it earns a window. The account's
    // own money does not: there is nothing to spend it down against and nothing to
    // reset.
    let windows = match mode {
        Mode::Account => Vec::new(),
        Mode::Token => key_window(&record, per_unit, value, &unit)
            .into_iter()
            .collect(),
    };

    Ok(Observation {
        // NewAPI reports no plan name on this endpoint, and a billing group is not a
        // plan: nothing is promoted into the field.
        plan: None,
        windows,
        balances: vec![Balance { value, unit }],
        // A finite balance was converted above; a site never reports both an amount
        // and "no upper bound" for the same record.
        unlimited: false,
        reset_cards: None,
        // The body carries no observation time of its own; `observed_at` is the moment
        // quorgi read the answer.
        source_time: None,
    })
}

/// What the authenticated record says there is to convert into money.
enum Reading {
    /// A number of quota units, under the provider's own field name.
    Balance { value: f64, field: &'static str },
    /// An account that says it is uncapped: no number exists to report.
    Unlimited,
}

/// Reads the balance field the selected mode's endpoint carries.
///
/// The failure names the field that was missing, so a person can tell a shape change
/// from a refusal. An unreadable field is unknown, never zero (PRD C26).
///
/// "Unlimited" is checked first, in both modes: it is not a number to read, and an
/// account that says it is uncapped has no balance however the other fields look.
fn reading(record: &Envelope, mode: Mode) -> Result<Reading, Failure> {
    if record.boolean(&["unlimited_quota"]) == Some(true) {
        return Ok(Reading::Unlimited);
    }

    match mode {
        Mode::Account => {
            // NewAPI's second spelling of the same statement: a quota of -1 is not a
            // debt, it is "no cap". Reading it keeps a site that omits the flag from
            // producing a negative balance.
            if record.number(&["quota"]) == Some(-1.0) {
                return Ok(Reading::Unlimited);
            }

            record
                .number(&["quota"])
                .map(|value| Reading::Balance {
                    value,
                    field: "quota",
                })
                .ok_or_else(|| {
                    unavailable(
                        "the provider's account endpoint reported no quota, so there is no balance",
                    )
                })
        }
        Mode::Token => record
            .number(&["total_available"])
            .map(|value| Reading::Balance {
                value,
                field: "total_available",
            })
            .ok_or_else(|| {
                unavailable(
                    "the provider's token endpoint reported no total_available, so there is no balance",
                )
            }),
    }
}

/// The key's quota as an allowance: what the account granted it, what it has spent, and
/// when it expires.
///
/// `remaining` is the balance this refresh already converted, so the window and the
/// balance cannot disagree about the same money. No granted quota means no allowance:
/// there is no denominator to meter against, and an uncapped key never reaches here.
fn key_window(record: &Envelope, per_unit: f64, remaining: f64, unit: &Unit) -> Option<Window> {
    let granted = record
        .number(&["total_granted"])
        .filter(|value| *value > 0.0)?;
    let used = record.number(&["total_used"]).unwrap_or(0.0).max(0.0);
    // An account can let a key overspend its grant. The meter still belongs between
    // empty and full rather than off the end of the bar.
    let used_percent = (used / granted * 100.0).clamp(0.0, 100.0);

    let amount = |quota: f64| Amount {
        value: quota / per_unit,
        unit: unit.clone(),
    };

    Some(Window {
        id: "key".to_string(),
        // The key names itself in the body; nothing quorgi made up is preferred over it.
        name: record
            .text(&["name"])
            .unwrap_or_else(|| "Key quota".to_string()),
        primary: true,
        kind: WindowKind::Allowance,
        duration_secs: None,
        anchor: None,
        starts_at: None,
        // An allowance does not refill, so there is no reset to wait for.
        resets_at: None,
        expires_at: expiry(record),
        used: Some(amount(used)),
        limit: Some(amount(granted)),
        remaining: Some(Amount {
            value: remaining,
            unit: unit.clone(),
        }),
        used_percent: Some(used_percent),
        remaining_percent: Some(100.0 - used_percent),
    })
}

/// The key's expiry, when the site names a moment rather than NewAPI's `0` for "never".
fn expiry(record: &Envelope) -> Option<Timestamp> {
    let seconds = record.number(&["expires_at"])?;
    if !(seconds.is_finite() && seconds > 0.0) {
        return None;
    }

    Timestamp::from_second(seconds.round() as i64).ok()
}

/// The base URL an account names. Unlike other providers there is no default: a
/// self-hosted site has no canonical address, so a missing one is `misconfigured`.
fn base_url(account: &Account) -> Result<String, Failure> {
    let Some(base) = base_url_override(account) else {
        return Err(Failure::misconfigured(
            "the newapi provider needs a base_url naming its site, and this account declares none",
        ));
    };
    Ok(api_root(base))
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

/// The numeric user id this account knows, if any.
///
/// The account's own option wins: it is the value written for this site, while a
/// credential file may be shared. A credential that records an account id is the
/// fallback, so a file-based credential needs no second copy of the number.
///
/// The id is no longer a mode switch, only the optional `New-Api-User` header. It is
/// still read here, in one place, because both the adapter and `doctor` have to agree
/// on whether an account configures one.
pub fn user_id(account: &Account, credential_id: Option<&str>) -> Option<String> {
    account.option_text("user_id").or_else(|| {
        credential_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
    })
}

/// A refusal of the authenticated endpoint, with the hint its mode earns.
///
/// Only `unauthenticated` answers the question the hint is about: a rate limit, a 5xx
/// or a bad body would send a person to a setting that cannot fix them. The hint is
/// appended after the message has been capped at the room it leaves, so the cap holds
/// and the hint itself is never the part that gets cut.
fn with_hint(mut failure: Failure, mode: Mode) -> Failure {
    if failure.status != Status::Unauthenticated {
        return failure;
    }

    let hint = mode.hint();
    let room = MAX_ERROR_CHARS.saturating_sub(hint.chars().count());
    let message = truncate(&failure.message, room);
    failure.message = format!("{message}{hint}");
    failure
}

/// The site root an account's base URL names.
///
/// A base that already ends in the `/api` prefix every endpoint path carries is the
/// same site, so the segment is dropped before the shared join and not repeated.
fn api_root(base: &str) -> String {
    let base = base.trim_end_matches('/');
    base.strip_suffix("/api").unwrap_or(base).to_string()
}

/// The authenticated GET: the key as a bearer token, and the site's user id when the
/// account configures one. Only account mode passes an id: the header is that
/// endpoint's, and the token endpoint takes the key alone.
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
///
/// `subject` is what a refusal blames, which differs by endpoint: an account record
/// rejection is about the credential or the user id, a token record's about the key.
fn get(
    http: &dyn HttpClient,
    request: &HttpRequest,
    redactor: &Redactor,
    subject: &str,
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
    if let Some(failure) = refusal(
        response.status,
        parsed.as_ref(),
        &response.body,
        redactor,
        subject,
    ) {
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

    /// A field as a bool, read with the same leniency as the adapter's envelope.
    fn boolean(&self, names: &[&str]) -> Option<bool> {
        self.field(names).and_then(|value| match value {
            Value::Bool(flag) => Some(*flag),
            Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            },
            Value::Number(number) => number.as_f64().map(|number| number != 0.0),
            _ => None,
        })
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
    subject: &str,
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

    let message = refusal_message(kind, subject, &status_location(status, body_code));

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
    use super::{ID, Mode, api_root};
    use crate::common::endpoint_url;
    use quorgi_core::domain::Status;

    /// The URL one endpoint of one site is asked at, through the same two steps the
    /// adapter takes: drop a redundant `/api` prefix, then join.
    fn url(base: &str, path: &str) -> String {
        endpoint_url(&api_root(base), path)
    }

    #[test]
    fn an_explicit_mode_wins_over_the_user_id_rule() {
        assert_eq!(Mode::resolve(Some("account"), None), Ok(Mode::Account));
        assert_eq!(Mode::resolve(Some("token"), Some("42")), Ok(Mode::Token));
        // A value a person types, not a protocol token: case and padding are forgiven.
        assert_eq!(Mode::resolve(Some(" Account "), None), Ok(Mode::Account));
        assert_eq!(Mode::resolve(Some("TOKEN"), Some("42")), Ok(Mode::Token));
    }

    #[test]
    fn no_explicit_mode_keeps_the_user_id_rule() {
        assert_eq!(Mode::resolve(None, Some("42")), Ok(Mode::Account));
        assert_eq!(Mode::resolve(None, None), Ok(Mode::Token));
    }

    #[test]
    fn an_unknown_mode_names_both_accepted_values_and_the_value_written() {
        let failure = Mode::resolve(Some("jwt"), Some("42")).expect_err("not a mode");

        assert_eq!(failure.status, Status::Misconfigured);
        assert!(
            failure.message.contains("\"account\""),
            "{}",
            failure.message
        );
        assert!(failure.message.contains("\"token\""), "{}", failure.message);
        assert!(failure.message.contains("\"jwt\""), "{}", failure.message);
    }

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
            url("https://site.example.com", "/api/user/self"),
            "https://site.example.com/api/user/self"
        );
        assert_eq!(
            url("https://site.example.com/", "/api/user/self"),
            "https://site.example.com/api/user/self"
        );
    }

    #[test]
    fn a_base_that_already_ends_in_api_is_not_extended_twice() {
        assert_eq!(
            url("https://site.example.com/api", "/api/status"),
            "https://site.example.com/api/status"
        );
        assert_eq!(
            url("https://site.example.com/gateway/api/", "/api/status"),
            "https://site.example.com/gateway/api/status"
        );
    }

    #[test]
    fn a_base_that_names_the_whole_endpoint_is_not_doubled() {
        assert_eq!(
            url("https://site.example.com/api/user/self", "/api/user/self"),
            "https://site.example.com/api/user/self"
        );
        assert_eq!(
            url(
                "https://site.example.com/api/usage/token/",
                "/api/usage/token/"
            ),
            "https://site.example.com/api/usage/token"
        );
    }

    #[test]
    fn a_site_deployed_under_a_subpath_keeps_it() {
        assert_eq!(
            url("https://example.com/newapi", "/api/user/self"),
            "https://example.com/newapi/api/user/self"
        );
    }
}
