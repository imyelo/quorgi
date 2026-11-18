//! The data model: accounts as declared, snapshots as observed.
//!
//! Nothing here derives or invents a number. A value the provider did not give
//! stays absent, and an account that was never refreshed carries no numbers at all.

use jiff::Timestamp;
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use toml_edit::Table;

/// Stable identity of an account, a slug such as `codex-work`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccountId(String);

impl AccountId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for AccountId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Stable identity of a provider, such as `codex`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProviderId(String);

impl ProviderId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ProviderId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One explicitly declared, individually queryable unit of one provider.
#[derive(Debug, Clone)]
pub struct Account {
    pub id: AccountId,
    pub provider: ProviderId,
    /// Display name. Never contains an email address; defaults to the id.
    pub label: String,
    pub credential: CredentialRef,
    /// Provider specific settings, carried verbatim.
    pub options: Table,
    pub enabled: bool,
}

impl Account {
    /// One `options` value as text: a string (trimmed) or an integer in decimal form.
    ///
    /// Reading both spellings here keeps `user_id = 1` and `user_id = "1"` the same
    /// setting. An empty string is absent, because a blank value would only be sent as
    /// an empty header.
    pub fn option_text(&self, name: &str) -> Option<String> {
        let text = match self.options.get(name)?.as_value()? {
            toml_edit::Value::String(value) => value.value().trim().to_string(),
            toml_edit::Value::Integer(value) => value.value().to_string(),
            _ => return None,
        };
        (!text.is_empty()).then_some(text)
    }
}

/// Where an account's secret is read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialKind {
    /// An environment variable.
    Env,
    /// An entry in this project's own secret store.
    Secret,
    /// An explicitly named external file, read only.
    File,
    /// An entry the operating system's keychain, named `service/account`.
    Keychain,
    /// A credential quorgi obtained itself and stores under its config directory.
    Managed,
    /// No secret: the provider is queried anonymously.
    None,
}

#[derive(Debug, Clone)]
pub struct CredentialRef {
    pub kind: CredentialKind,
    /// Variable name, secret key, file path, keychain `service/account`, or managed
    /// credential name. Absent only for [`CredentialKind::None`].
    pub name: Option<String>,
}

/// The outcome of the last refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    Unauthenticated,
    RateLimited,
    Unavailable,
    Misconfigured,
    /// A precondition held the refresh: no provider was asked, and the numbers are
    /// still the last ones observed. Not a failure, so nothing was attempted and no
    /// backoff applies (ADR-0012).
    Held,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Unauthenticated => "unauthenticated",
            Self::RateLimited => "rate_limited",
            Self::Unavailable => "unavailable",
            Self::Misconfigured => "misconfigured",
            Self::Held => "held",
        }
    }
}

impl Serialize for Status {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

/// One limit or allowance an account reports.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Window {
    /// Stable key: the provider's own, else derived from `duration_secs`.
    pub id: String,
    pub name: String,
    /// The window an adapter designates to represent the account.
    pub primary: bool,
    pub kind: WindowKind,
    pub duration_secs: Option<u64>,
    pub anchor: Option<Anchor>,
    pub starts_at: Option<Timestamp>,
    /// Recurring windows reset here.
    pub resets_at: Option<Timestamp>,
    /// Allowances expire here.
    pub expires_at: Option<Timestamp>,
    pub used: Option<Amount>,
    pub limit: Option<Amount>,
    pub remaining: Option<Amount>,
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowKind {
    /// A window that refills periodically.
    Recurring,
    /// A window granted once, with a start and an expiry.
    Allowance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    Rolling,
    Calendar,
    Anniversary,
}

/// A quantity and the unit it is measured in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Amount {
    pub value: f64,
    pub unit: Unit,
}

/// What a quantity counts. A currency is a unit, never a separate field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unit {
    Tokens,
    Credits,
    Requests,
    Searches,
    Usd {
        currency: String,
    },
    /// A unit quorgi does not know. The value is kept, not dropped.
    Unknown,
}

impl Serialize for Unit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Tokens => serializer.serialize_str("tokens"),
            Self::Credits => serializer.serialize_str("credits"),
            Self::Requests => serializer.serialize_str("requests"),
            Self::Searches => serializer.serialize_str("searches"),
            Self::Unknown => serializer.serialize_str("unknown"),
            Self::Usd { currency } => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("usd", currency)?;
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Unit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            Name(String),
            Usd { usd: String },
        }

        Ok(match Wire::deserialize(deserializer)? {
            Wire::Name(name) => match name.as_str() {
                "tokens" => Self::Tokens,
                "credits" => Self::Credits,
                "requests" => Self::Requests,
                "searches" => Self::Searches,
                _ => Self::Unknown,
            },
            Wire::Usd { usd } => Self::Usd { currency: usd },
        })
    }
}

/// Prepaid money or credits an account holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Balance {
    pub value: f64,
    pub unit: Unit,
}

/// Reset cards the account holds. The count is always known; the cards may not be.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResetCards {
    pub count: u32,
    /// `None` when the detail endpoint failed, an empty list when it returned none.
    pub cards: Option<Vec<ResetCard>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResetCard {
    /// Absent means the card never expires.
    pub expires_at: Option<Timestamp>,
    /// The provider's own status string, unnormalised.
    pub status: String,
}

/// Why a snapshot is not `ok`. A credential path may appear here because diagnosis
/// needs it; a credential value or file content never may (C24).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    pub message: String,
}

impl ErrorInfo {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// What one successful fetch learned, before anyone stamps it into a snapshot.
///
/// An adapter produces this and nothing else: it has no account identity, no
/// observation time and no memory of the previous snapshot. Merging a failure with
/// what was already observed is the coordinator's job.
#[derive(Debug, Clone, Default)]
pub struct Observation {
    pub plan: Option<String>,
    pub windows: Vec<Window>,
    pub balances: Vec<Balance>,
    pub reset_cards: Option<ResetCards>,
    /// The provider saying spending is uncapped. It carries no number and it is not a
    /// balance: the account either is unlimited or is not.
    pub unlimited: bool,
    /// The provider's own observation time, when it sends one.
    pub source_time: Option<Timestamp>,
}

/// Why an attempt did not produce an [`Observation`], and what it says about the account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub status: Status,
    pub message: String,
}

impl Failure {
    /// A problem with the configuration or a credential file: nothing was requested.
    pub fn misconfigured(message: impl Into<String>) -> Self {
        Self {
            status: Status::Misconfigured,
            message: message.into(),
        }
    }

    /// A credential the provider will not accept, such as an expired token.
    pub fn unauthenticated(message: impl Into<String>) -> Self {
        Self {
            status: Status::Unauthenticated,
            message: message.into(),
        }
    }
}

/// The stored answer for one account at one moment.
///
/// `observed_at` is when the data was actually read. A failed refresh leaves it
/// alone, so staleness grows instead of being reset by an attempt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub account: AccountId,
    pub provider: ProviderId,
    pub status: Status,
    pub plan: Option<String>,
    pub windows: Vec<Window>,
    /// One account may hold balances in several currencies. Files written before
    /// `balances` was an array have no such key; they load with an empty list
    /// instead of being thrown away as corrupt (C32).
    #[serde(default)]
    pub balances: Vec<Balance>,
    /// The provider saying spending is uncapped. It is a fact about the account, so it
    /// sits beside the balances rather than inside one: there is no number to hold, and
    /// an account either is unlimited or is not. Files written before this key existed
    /// load as `false` (C32).
    #[serde(default)]
    pub unlimited: bool,
    pub reset_cards: Option<ResetCards>,
    pub observed_at: Option<Timestamp>,
    pub source_time: Option<Timestamp>,
    pub error: Option<ErrorInfo>,
}

impl Snapshot {
    /// An account that has never been refreshed: no numbers, no error, `unavailable`.
    pub fn unrefreshed(account: &Account) -> Self {
        Self {
            account: account.id.clone(),
            provider: account.provider.clone(),
            status: Status::Unavailable,
            plan: None,
            windows: Vec::new(),
            balances: Vec::new(),
            unlimited: false,
            reset_cards: None,
            observed_at: None,
            source_time: None,
            error: None,
        }
    }

    /// A successful attempt: replace every observed value, stamp the moment it was
    /// read, and clear the error of the previous attempt.
    pub fn observed(account: &Account, at: Timestamp, observation: Observation) -> Self {
        Self {
            account: account.id.clone(),
            provider: account.provider.clone(),
            status: Status::Ok,
            plan: observation.plan,
            windows: observation.windows,
            balances: observation.balances,
            unlimited: observation.unlimited,
            reset_cards: observation.reset_cards,
            observed_at: Some(at),
            source_time: observation.source_time,
            error: None,
        }
    }

    /// A failed attempt: keep every observed value and the old observation time,
    /// change only what the attempt learned. A failure never erases numbers.
    pub fn failed(previous: &Snapshot, failure: Failure) -> Self {
        Self {
            status: failure.status,
            error: Some(ErrorInfo::new(failure.message)),
            ..previous.clone()
        }
    }

    /// A held refresh: a precondition said no, so no provider was asked.
    ///
    /// The numbers and their observation time are the previous ones untouched — the
    /// account was not read, so nothing about it is newer than it was, and only the
    /// reason is new. A held refresh is not a failure: `refresh` still reports it as
    /// an error, but it records no attempt and earns no backoff (ADR-0012).
    pub fn held(previous: &Snapshot, reason: impl Into<String>) -> Self {
        Self {
            status: Status::Held,
            error: Some(ErrorInfo::new(reason)),
            ..previous.clone()
        }
    }
}
