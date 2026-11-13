//! What a surface reads: the versioned JSON envelope and the minimal text shape.
//!
//! The envelope has exactly two keys and each account object exactly twelve, in a
//! fixed order. A value quorgi does not have is `null`; the key is never dropped,
//! so a parser never has to guess whether a field is missing or empty.
//!
//! `age_secs` and `stale` are derived at print time, never stored: changing a TTL
//! reclassifies an old snapshot immediately, without touching the cache. Freshness
//! is the caller's business because only it knows which provider an account speaks to
//! and what TTL that provider is configured with.

use jiff::Timestamp;
use serde::Serialize;

use crate::domain::{AccountId, Balance, ProviderId, ResetCards, Snapshot, Status, Window};
use crate::redact::redact;

/// The only version number this build writes. It grows, it never changes meaning.
pub const SCHEMA_VERSION: u32 = 1;

/// `{"schema_version":1,"accounts":[...]}`
pub fn render_json(snapshots: &[Snapshot]) -> String {
    render_json_at(snapshots, Timestamp::now())
}

/// `{"schema_version":1,"accounts":[...]}`, with age measured against `now` and no
/// TTL known, so nothing is reported as stale.
pub fn render_json_at(snapshots: &[Snapshot], now: Timestamp) -> String {
    render_json_at_with(snapshots, now, |_| None)
}

/// The envelope with each account judged against its own current TTL.
///
/// `ttl_secs` is asked once per snapshot; `None` means this build does not know how
/// long the data stays fresh, and the account is reported as not stale.
pub fn render_json_at_with(
    snapshots: &[Snapshot],
    now: Timestamp,
    ttl_secs: impl Fn(&Snapshot) -> Option<u64>,
) -> String {
    let envelope = Envelope {
        schema_version: SCHEMA_VERSION,
        accounts: snapshots
            .iter()
            .map(|snapshot| AccountWire::new(snapshot, now, ttl_secs(snapshot)))
            .collect(),
    };

    serde_json::to_string(&envelope).expect("the envelope holds nothing that cannot be serialised")
}

/// One line per account: the id and its status. Deliberately plain, because a
/// surface that wants more is a surface that should read `--json`.
pub fn render_text(snapshots: &[Snapshot]) -> String {
    let mut out = String::new();
    for snapshot in snapshots {
        out.push_str(snapshot.account.as_str());
        out.push_str("  ");
        out.push_str(snapshot.status.as_str());
        out.push('\n');
    }
    out
}

#[derive(Debug, Serialize)]
struct Envelope<'a> {
    schema_version: u32,
    accounts: Vec<AccountWire<'a>>,
}

/// One account in the envelope. Field order is contractual.
#[derive(Debug, Serialize)]
struct AccountWire<'a> {
    account: &'a AccountId,
    provider: &'a ProviderId,
    status: Status,
    plan: Option<&'a str>,
    windows: &'a [Window],
    balance: Option<&'a Balance>,
    reset_cards: Option<&'a ResetCards>,
    observed_at: Option<Timestamp>,
    source_time: Option<Timestamp>,
    age_secs: Option<u64>,
    stale: bool,
    error: Option<ErrorWire>,
}

/// The error as it leaves the process: a provider response may quote a credential,
/// so the message is rewritten here rather than trusted as stored.
#[derive(Debug, Serialize)]
struct ErrorWire {
    message: String,
}

impl<'a> AccountWire<'a> {
    fn new(snapshot: &'a Snapshot, now: Timestamp, ttl_secs: Option<u64>) -> Self {
        let age_secs = snapshot
            .observed_at
            .map(|observed| now.as_second().saturating_sub(observed.as_second()).max(0) as u64);

        Self {
            account: &snapshot.account,
            provider: &snapshot.provider,
            status: snapshot.status,
            plan: snapshot.plan.as_deref(),
            windows: &snapshot.windows,
            balance: snapshot.balance.as_ref(),
            reset_cards: snapshot.reset_cards.as_ref(),
            observed_at: snapshot.observed_at,
            source_time: snapshot.source_time,
            age_secs,
            // A snapshot that was never observed has no age, so it is not stale.
            stale: match (age_secs, ttl_secs) {
                (Some(age), Some(ttl)) => age > ttl,
                _ => false,
            },
            error: snapshot.error.as_ref().map(|error| ErrorWire {
                message: redact(&error.message),
            }),
        }
    }
}
