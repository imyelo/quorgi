//! The magpie adapter: one GET to the local aggregator, one upstream shown as it is.
//!
//! magpie (`yetone/magpie`) polls several upstreams and serves one JSON list of what
//! each of them said. quorgi reads that list at
//! `http://127.0.0.1:3425/v1/magpie/quotas` and turns exactly one entry into an
//! [`Observation`]: the entry this account names with `options.upstream =
//! "<provider>/<kind>"`. One endpoint answers for every upstream, so the selection is
//! the account's, not the service's. A missing, malformed or unmatched selector is
//! `misconfigured`, and the message lists the upstreams the service actually reported
//! — the answer is the only place that list exists, so the one GET happens even when
//! the selector is missing. That is the price of a diagnostic that says what does
//! exist instead of only what does not.
//!
//! `options.base_url` overrides the address, for a magpie that is not on this machine.
//! Nothing is inferred from the address: the default is the loopback service and
//! whatever an account names is used as it is written.
//!
//! # Credentials
//!
//! A loopback call needs none, and the adapter sends no `Authorization` header at all:
//! the key named `magpie` in magpie's own configuration is the gateway key for
//! non-loopback access, and this adapter has no measured scheme for it. An account
//! that declares a credential is not an error — the value is simply not sent — but a
//! gateway that demands one will answer 401, which is `unauthenticated` with a message
//! that says so.
//!
//! # Mapping
//!
//! Windows are the upstream's, in the order and with the names the provider used. A
//! window carries `used` and `remaining` and nothing else: no key, no duration, no
//! limit, no percentage. So the id is the name slug (`5 hours` → `5-hours`, PRD C2's
//! last fallback, and no duration is guessed from the words), the limit is
//! `used + remaining`, and the percentage is derived from those two. On this machine
//! the pair summed to 100 for every window, but the payload does not say the numbers
//! are percentages and does not name what they count, so they stay unknown-unit
//! amounts rather than being relabelled. A window whose amounts do not both arrive
//! gets no limit and no percentage: an absent remainder is not a zero. `resetsAt` is
//! RFC 3339 carrying an offset (or `Z` from some upstreams) and becomes UTC; an absent
//! one stays absent.
//!
//! A balance is a **string**, not a number, and one entry may hold more than one
//! currency (`¥99.99 · $9.99`), so it becomes one [`Balance`] per ` · ` component
//! (PRD C31). Each component is a sign, an amount and a currency: `$` is USD, `¥` is
//! CNY, `€` is EUR, `£` is GBP, and a leading three-letter code is that code. The yuan
//! and yen share the glyph, and the entries on this machine are CN providers, so `¥`
//! is read as CNY; a JPY figure would be misread as CNY, and there is nothing in the
//! payload to tell them apart. Anything else keeps the number with [`Unit::Unknown`],
//! and a component that is not a finite number is dropped rather than repaired.
//!
//! `plan` is the entry's `plan` when it is a non-empty string. `source_time` is its
//! `readAt` — the moment magpie read the upstream, which is genuinely when the numbers
//! were read, not when quorgi asked. Extra fields (`lastServedAt`, `until`, `renew`,
//! `resets`, `last`) describe magpie's own bookkeeping and have no place in the model,
//! so they are ignored instead of being invented into it.
//!
//! No window is marked `primary` (C30): magpie's order is the upstream's, and picking
//! one to lead would be a semantic choice the payload does not make. The coordinator
//! takes the first as the representative window.
//!
//! # Failure classification
//!
//! One refresh is one GET. A refused connection is `unavailable` with a message that
//! names the address and says the local service is probably not running; a timeout is
//! `unavailable` as well. HTTP 401 or 403 is `unauthenticated` — on a loopback service
//! that is a gateway in front of it refusing quorgi, and the message says the adapter
//! sends no credential — and 429 is `rate_limited`. Every other status, and a success
//! body that is not the documented list, is `unavailable`. Nothing is shared between
//! accounts, so a stopped magpie costs the magpie accounts their numbers and leaves
//! every other account untouched.
//!
//! # Confidence in the shape
//!
//! The opposite of the other adapters: this provider's fixture is a real capture (see
//! `tests/fixtures/recorded/magpie-2026-11-14/`), so the names and types above are
//! measured, not documented. The capture also settled three things a document would
//! have got wrong: `resetsAt` is not always offset-bearing (`opencode-go` sends `Z`),
//! a plan entry may omit `plan` entirely rather than sending `null`, and a window may
//! carry no `resetsAt` at all. Numeric fields are still read leniently (PRD C26): a
//! JSON string holding a number is a number, and one unreadable value is unknown
//! rather than a failed body.

use std::collections::HashSet;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer};
use toml_edit::Item;

use quorgi_core::config::ProviderConfig;
use quorgi_core::coordinator::RefreshPolicy;
use quorgi_core::domain::{
    Account, Amount, Balance, Failure, Observation, Status, Unit, Window, WindowKind,
};
use quorgi_core::normalise::{dedupe_id, percentages, window_id, window_name};
use quorgi_core::redact::Redactor;

use crate::FetchContext;
use crate::http::{HttpError, HttpRequest};

/// The id the registry, config and the CLI agree on.
pub const ID: &str = "magpie";

/// Where the local magpie service listens when an account does not override it.
pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:3425";

/// The aggregated quota list.
pub const QUOTAS_PATH: &str = "/v1/magpie/quotas";

/// The account option naming the one upstream this account represents.
const UPSTREAM_OPTION: &str = "upstream";

/// One refresh per two minutes at most.
///
/// The call itself is one request to loopback, but it is not free for the machine: the
/// capture's `lastServedAt` values moved to within seconds of the request, so magpie
/// reads its upstreams when it is asked and stale. Two minutes bounds how often
/// quorgi can be the reason five providers are polled, while still letting an explicit
/// `get` after a burst show the change that prompted it.
pub const DEFAULT_MIN_INTERVAL_SECS: u64 = 120;

/// Data older than five minutes is reported as stale.
///
/// The fastest window magpie serves is five hours, so five minutes is one sixtieth of
/// it: a bar that far behind cannot hide a change a person would act on, and an
/// implicit query does not re-read data magpie itself has not refreshed.
pub const DEFAULT_TTL_SECS: u64 = 300;

const USER_AGENT: &str = concat!("quorgi/", env!("CARGO_PKG_VERSION"));
const MAX_ERROR_CHARS: usize = 200;

/// The separator magpie joins several currencies with: `¥99.99 · $9.99`.
const BALANCE_SEPARATOR: char = '·';

/// Fetches and normalises one account: the selected upstream, or the failure that
/// explains why there is none.
///
/// One call is one refresh and one request, whatever the selection turns out to be. The
/// adapter knows nothing about a previous snapshot; the caller merges.
pub fn fetch(account: &Account, ctx: &FetchContext<'_>) -> Result<Observation, Failure> {
    let url = quotas_url(&base_url(account));
    let redactor = Redactor::new();

    let response = match ctx.http.execute(&quotas_get(&url)) {
        Ok(response) => response,
        Err(error) => return Err(describe_http_error(&error, &url, &redactor)),
    };

    if !(200..300).contains(&response.status) {
        return Err(status_failure(response.status, &response.body, &redactor));
    }

    let Ok(body) = serde_json::from_slice::<QuotaList>(&response.body) else {
        return Err(unavailable(format!(
            "the magpie service at {url} answered HTTP {} with a body that is not JSON",
            response.status
        )));
    };

    let Some(upstreams) = body.upstreams() else {
        return Err(unavailable(format!(
            "the magpie service at {url} answered HTTP {} without a list of upstreams",
            response.status
        )));
    };

    let upstream = select(&upstreams, account)?;
    Ok(normalise(upstream))
}

/// The coordination limits for a magpie account: adapter defaults, minus any
/// `[providers.magpie]` override.
pub fn limits(overrides: Option<&ProviderConfig>) -> RefreshPolicy {
    crate::policy(DEFAULT_MIN_INTERVAL_SECS, DEFAULT_TTL_SECS, overrides)
}

/// The one GET a refresh makes: JSON, and quorgi's own user agent.
///
/// No `Authorization` header travels with it: the loopback service does not check one,
/// and the gateway key magpie documents for remote access has no measured scheme here.
fn quotas_get(url: &str) -> HttpRequest {
    HttpRequest::get(url)
        .header("Accept", "application/json")
        .header("User-Agent", USER_AGENT)
}

/// The base URL an account asks for, or the local service.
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

/// The quota endpoint for one base URL. A base that already names the endpoint is used
/// as it is, so a pasted full URL does not grow a second path.
fn quotas_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    if base.ends_with(QUOTAS_PATH) {
        base.to_string()
    } else {
        format!("{base}{QUOTAS_PATH}")
    }
}

// --- Envelope -----------------------------------------------------------------

/// The response envelope: `{"object":"list","data":[ ... ]}`.
///
/// Only `data` is read. `object` is the provider's own type tag and adds nothing to a
/// list; every other field of an entry stays a JSON value so one unexpected shape
/// cannot fail the body.
#[derive(Debug, Default, Deserialize)]
struct QuotaList {
    #[serde(default)]
    data: Option<serde_json::Value>,
}

impl QuotaList {
    /// The upstream entries, or `None` when the body did not carry a list at all.
    ///
    /// An entry that is not an object is skipped: it names no upstream and could never
    /// be selected, so it costs only itself.
    fn upstreams(&self) -> Option<Vec<Upstream>> {
        let items = self.data.as_ref()?.as_array()?;
        Some(
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<Upstream>(item.clone()).ok())
                .collect(),
        )
    }
}

/// One upstream as magpie described it. Every field is optional and lenient: an
/// upstream that stops sending a field costs that field, not the entry.
#[derive(Debug, Default, Clone, Deserialize)]
struct Upstream {
    /// magpie's key for the upstream, such as `zai` or `minimax-cn`. Its `name`
    /// (`Z.ai`) is documentation for a person reading magpie's own output: the model
    /// names an account by its label, so only the key is read.
    #[serde(default, deserialize_with = "lenient_text")]
    provider: Option<String>,
    /// `plan` or `balance`: what kind of answer this entry carries.
    #[serde(default, deserialize_with = "lenient_text")]
    kind: Option<String>,
    /// The windows, kept as JSON so one malformed window costs only itself.
    #[serde(default)]
    windows: Option<serde_json::Value>,
    /// The money string: one amount, or several joined by [`BALANCE_SEPARATOR`].
    #[serde(default, deserialize_with = "lenient_text")]
    balance: Option<String>,
    /// The upstream's plan label, when it has one.
    #[serde(default, deserialize_with = "lenient_text")]
    plan: Option<String>,
    /// When magpie read the upstream, in RFC 3339.
    #[serde(rename = "readAt", default, deserialize_with = "lenient_text")]
    read_at: Option<String>,
}

/// One window as the upstream described it: a name and two counts.
#[derive(Debug, Default, Clone, Deserialize)]
struct WindowPayload {
    #[serde(default, deserialize_with = "lenient_text")]
    name: Option<String>,
    #[serde(default, deserialize_with = "lenient_number")]
    used: Option<f64>,
    #[serde(default, deserialize_with = "lenient_number")]
    remaining: Option<f64>,
    /// RFC 3339 with an offset, or `Z`, or absent.
    #[serde(rename = "resetsAt", default, deserialize_with = "lenient_text")]
    resets_at: Option<String>,
}

// --- Selection ----------------------------------------------------------------

/// The entry this account represents, or the failure that says which ones exist.
///
/// The selector is `<provider>/<kind>` and must match an entry exactly: magpie serves
/// one list for every upstream, so a selector that matches nothing has to be reported
/// rather than guessed at.
fn select<'a>(upstreams: &'a [Upstream], account: &Account) -> Result<&'a Upstream, Failure> {
    let selector = account
        .options
        .get(UPSTREAM_OPTION)
        .and_then(Item::as_str)
        .map(str::trim)
        .filter(|selector| !selector.is_empty());

    let listing = available(upstreams);

    let Some((provider, kind)) = selector.and_then(split_selector) else {
        let message = match selector {
            Some(selector) => format!(
                "options.upstream must be \"<provider>/<kind>\", not \"{selector}\"; the magpie service lists: {listing}"
            ),
            None => format!(
                "this account has no options.upstream, so quorgi cannot tell which upstream it is; the magpie service lists: {listing}"
            ),
        };
        return Err(Failure::misconfigured(truncate(&message, MAX_ERROR_CHARS)));
    };

    upstreams
        .iter()
        .find(|upstream| {
            upstream.provider.as_deref() == Some(provider)
                && upstream.kind.as_deref() == Some(kind)
        })
        .ok_or_else(|| {
            Failure::misconfigured(truncate(
                &format!(
                    "the magpie service lists no upstream \"{provider}/{kind}\"; it lists: {listing}"
                ),
                MAX_ERROR_CHARS,
            ))
        })
}

/// Splits `provider/kind`. Anything else — no slash, an empty half, a third segment —
/// is not a selector and is reported as such instead of being half-applied.
fn split_selector(selector: &str) -> Option<(&str, &str)> {
    let (provider, kind) = selector.split_once('/')?;
    let provider = provider.trim();
    let kind = kind.trim();
    (!provider.is_empty() && !kind.is_empty() && !kind.contains('/')).then_some((provider, kind))
}

/// The upstreams the service reported, in its own order, for a failure message.
fn available(upstreams: &[Upstream]) -> String {
    if upstreams.is_empty() {
        return "none".to_string();
    }

    upstreams
        .iter()
        .map(|upstream| match (&upstream.provider, &upstream.kind) {
            (Some(provider), Some(kind)) => format!("{provider}/{kind}"),
            (Some(provider), None) => provider.clone(),
            (None, Some(kind)) => format!("?/{kind}"),
            (None, None) => "?".to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

// --- Normalisation ------------------------------------------------------------

fn normalise(upstream: &Upstream) -> Observation {
    Observation {
        plan: upstream
            .plan
            .as_deref()
            .map(str::trim)
            .filter(|plan| !plan.is_empty())
            .map(str::to_string),
        windows: windows(upstream),
        balances: upstream
            .balance
            .as_deref()
            .map(balances)
            .unwrap_or_default(),
        // This endpoint reports quota and money, not reset cards.
        reset_cards: None,
        // `readAt` is when magpie read the upstream, which is when these numbers were
        // read. `lastServedAt` is when magpie answered someone, not the same thing.
        source_time: upstream.read_at.as_deref().and_then(timestamp),
    }
}

fn windows(upstream: &Upstream) -> Vec<Window> {
    let Some(items) = upstream
        .windows
        .as_ref()
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };

    let mut used_ids = HashSet::new();
    items
        .iter()
        .filter_map(|item| serde_json::from_value::<WindowPayload>(item.clone()).ok())
        .map(|payload| build_window(&payload, &mut used_ids))
        .collect()
}

fn build_window(payload: &WindowPayload, used_ids: &mut HashSet<String>) -> Window {
    // Nothing but the name identifies a window here, so the id is the name slug. No
    // duration is read out of "5 hours": the words are the provider's, not a field.
    let base_id = window_id(None, None, payload.name.as_deref());
    let name = window_name(payload.name.as_deref(), &base_id);
    let id = dedupe_id(base_id, used_ids);

    // The upstream sends no limit; the two counts are all it has, and their sum is the
    // only bound it implies. One without the other is not a total.
    let limit = match (payload.used, payload.remaining) {
        (Some(used), Some(remaining)) => Some(used + remaining),
        _ => None,
    };
    let (used_percent, remaining_percent) = percentages(None, payload.used, limit);

    Window {
        id,
        name,
        // The coordinator designates the representative window (C30); magpie's order
        // is the upstream's and is not rearranged here.
        primary: false,
        // A quota window refills; without a start and an expiry there is nothing that
        // would make it an allowance.
        kind: WindowKind::Recurring,
        // Absent, not inferred from the name.
        duration_secs: None,
        anchor: None,
        starts_at: None,
        resets_at: payload.resets_at.as_deref().and_then(timestamp),
        expires_at: None,
        used: unknown_unit(payload.used),
        limit: unknown_unit(limit),
        remaining: unknown_unit(payload.remaining),
        used_percent,
        remaining_percent,
    }
}

/// A count whose unit the upstream did not name.
fn unknown_unit(value: Option<f64>) -> Option<Amount> {
    value.map(|value| Amount {
        value,
        unit: Unit::Unknown,
    })
}

// --- Balances -----------------------------------------------------------------

/// One balance entry as its parts: `¥99.99 · $9.99` is two balances, not one string.
fn balances(text: &str) -> Vec<Balance> {
    text.split(BALANCE_SEPARATOR)
        .filter_map(balance_component)
        .collect()
}

/// One component of a balance string, or `None` when it is not a finite amount.
///
/// The sign is part of the number, so `$-9.99` stays negative. A component that does
/// not parse is dropped: a repaired amount would be our arithmetic, not the provider's
/// figure.
fn balance_component(text: &str) -> Option<Balance> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }

    let mut characters = text.chars();
    if let Some(symbol) = characters.next().and_then(currency_symbol) {
        return Some(Balance {
            value: number(characters.as_str())?,
            unit: currency(symbol),
        });
    }

    if let Some((code, rest)) = split_currency_code(text) {
        return Some(Balance {
            value: number(rest)?,
            unit: currency(code),
        });
    }

    Some(Balance {
        value: number(text)?,
        unit: Unit::Unknown,
    })
}

/// The currencies whose sign is unambiguous enough to read. The yuan and yen share a
/// glyph and magpie's entries on this machine are CN providers, so `¥` is CNY; a JPY
/// figure would be misread as CNY and the payload cannot tell them apart.
fn currency_symbol(character: char) -> Option<&'static str> {
    match character {
        '$' => Some("USD"),
        '¥' | '￥' => Some("CNY"),
        '€' => Some("EUR"),
        '£' => Some("GBP"),
        _ => None,
    }
}

/// A leading three-letter currency code and the amount after it.
///
/// The code is the whole prefix, so `USDT` is not read as `USD` with a stray `T`.
fn split_currency_code(text: &str) -> Option<(&str, &str)> {
    let code = text.get(..3)?;
    if !code
        .chars()
        .all(|character| character.is_ascii_alphabetic())
    {
        return None;
    }

    let rest = text.get(3..)?;
    if rest
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic())
    {
        return None;
    }

    Some((code, rest))
}

/// A currency is a unit in this model, and its code says which one.
fn currency(code: &str) -> Unit {
    Unit::Usd {
        currency: code.to_ascii_uppercase(),
    }
}

/// A finite number, or nothing. Rust's parser accepts `inf` and `NaN`; a balance is
/// neither, so both are dropped with the unparseable text.
fn number(text: &str) -> Option<f64> {
    let value = text.trim().parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}

/// An RFC 3339 instant, converted to UTC by its own offset. An unreadable value is
/// absent; it is never replaced by "now".
fn timestamp(text: &str) -> Option<Timestamp> {
    text.trim().parse::<Timestamp>().ok()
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

fn lenient_number<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.as_ref().and_then(number_value))
}

/// A text field: a string as sent, a bare number as its decimal form, anything else
/// unknown. A wrong type here must not cost the rest of the entry.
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

// --- Failures -----------------------------------------------------------------

/// What a non-2xx answer means. Only the status can classify it, so the body is quoted
/// only as the short redacted snippet that explains it.
fn status_failure(status: u16, body: &[u8], redactor: &Redactor) -> Failure {
    let kind = match status {
        401 | 403 => Status::Unauthenticated,
        429 => Status::RateLimited,
        _ => Status::Unavailable,
    };

    let mut message = match kind {
        Status::Unauthenticated => format!(
            "the magpie service refused the request (HTTP {status}); this adapter sends no credential, so a gateway in front of magpie must not demand one"
        ),
        Status::RateLimited => {
            format!("the magpie service rate limited the request (HTTP {status})")
        }
        _ => format!("the magpie service returned HTTP {status}"),
    };

    let text = String::from_utf8_lossy(body);
    let snippet = truncate(&redactor.redact(&text), MAX_ERROR_CHARS / 2);
    if !snippet.trim().is_empty() {
        message.push_str(": ");
        message.push_str(&snippet);
    }

    Failure {
        status: kind,
        message: truncate(&message, MAX_ERROR_CHARS),
    }
}

/// Why no answer arrived. A stopped magpie lands here, and the message has to say so:
/// the alternative is a person wondering what quorgi broke.
fn describe_http_error(error: &HttpError, url: &str, redactor: &Redactor) -> Failure {
    let message = match error {
        HttpError::Timeout => format!("the magpie service at {url} did not answer in time"),
        HttpError::Transport(detail) => format!(
            "the magpie service is not running or not reachable at {url}: {}",
            redactor.redact(detail)
        ),
    };

    unavailable(truncate(&message, MAX_ERROR_CHARS))
}

fn unavailable(message: impl Into<String>) -> Failure {
    Failure {
        status: Status::Unavailable,
        message: message.into(),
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
    use super::{DEFAULT_MIN_INTERVAL_SECS, DEFAULT_TTL_SECS, quotas_url};
    use quorgi_core::config::ProviderConfig;

    #[test]
    fn the_adapter_defaults_apply_when_nothing_is_configured() {
        let defaults = super::limits(None);

        assert_eq!(defaults.min_interval_secs, DEFAULT_MIN_INTERVAL_SECS);
        assert_eq!(defaults.ttl_secs, DEFAULT_TTL_SECS);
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

        assert_eq!(super::limits(Some(&only_ttl)).min_interval_secs, 120);
        assert_eq!(super::limits(Some(&only_ttl)).ttl_secs, 900);
        assert_eq!(super::limits(Some(&both)).min_interval_secs, 30);
        assert_eq!(super::limits(Some(&both)).ttl_secs, 120);
    }

    #[test]
    fn the_loopback_endpoint_is_the_default() {
        assert_eq!(
            quotas_url(super::DEFAULT_BASE_URL),
            "http://127.0.0.1:3425/v1/magpie/quotas"
        );
    }

    #[test]
    fn an_overridden_base_gains_the_path_once() {
        assert_eq!(
            quotas_url("http://10.0.0.5:3425/"),
            "http://10.0.0.5:3425/v1/magpie/quotas"
        );
        assert_eq!(
            quotas_url("http://10.0.0.5:3425/v1/magpie/quotas/"),
            "http://10.0.0.5:3425/v1/magpie/quotas"
        );
        assert_eq!(
            quotas_url("https://gateway.example.com/magpie"),
            "https://gateway.example.com/magpie/v1/magpie/quotas"
        );
    }
}
