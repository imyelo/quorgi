//! What a surface reads: the versioned JSON envelope and the human text shape.
//!
//! The envelope has exactly two keys and each account object exactly twelve, in a
//! fixed order. A value quorgi does not have is `null`; the key is never dropped,
//! so a parser never has to guess whether a field is missing or empty.
//!
//! `age_secs` and `stale` are derived at print time, never stored: changing a TTL
//! reclassifies an old snapshot immediately, without touching the cache. Freshness
//! is the caller's business because only it knows which provider an account speaks to
//! and what TTL that provider is configured with.
//!
//! The human text is one line per window, with no headings, no colours, no widths and
//! no wrapping: the same bytes regardless of the terminal. `--json` is the contract;
//! this shape exists so a person can read the same snapshots.

use jiff::Timestamp;
use serde::Serialize;

use crate::domain::{
    AccountId, Balance, ProviderId, ResetCards, Snapshot, Status, Window, WindowKind,
};
use crate::normalise::format_countdown;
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

/// The human lines for these snapshots, judged against one clock and one TTL.
///
/// `label` names the account; `None` falls back to the account id, which is also what
/// a config without a label produces. The four columns are separated by two spaces:
///
/// ```text
/// codex-work  5h  42%  1h0m
/// codex-work  7d  71%  12h0m
/// codex-home  5h  42%  1h0m  auth!  ~12m
/// ```
///
/// An `Allowance` window shows its start and end instead of a countdown. A value
/// quorgi does not have is `--`, never a made-up zero.
pub fn render_text_at_with(
    snapshots: &[Snapshot],
    now: Timestamp,
    ttl_secs: impl Fn(&Snapshot) -> Option<u64>,
    label: impl Fn(&Snapshot) -> Option<String>,
) -> String {
    let mut out = String::new();

    for snapshot in snapshots {
        let name = label(snapshot).unwrap_or_else(|| snapshot.account.as_str().to_string());
        let age = age_secs(snapshot, now);
        let mut markers = status_marker(snapshot.status);
        if is_stale(age, ttl_secs(snapshot))
            && let Some(age) = age
        {
            markers.push(format!("~{}", format_age(age as i64)));
        }

        // An account with nothing to show still gets one line: a status marker is
        // the only thing left to say, and silence would hide the failure entirely.
        if snapshot.windows.is_empty() {
            out.push_str(&name);
            for marker in &markers {
                push_marker(&mut out, marker);
            }
            out.push('\n');
            continue;
        }

        for window in &snapshot.windows {
            out.push_str(&name);
            out.push_str("  ");
            out.push_str(&window.name);
            out.push_str("  ");
            out.push_str(&percent(window.used_percent));
            out.push_str("  ");
            out.push_str(&reset_column(window, now));
            for marker in &markers {
                push_marker(&mut out, marker);
            }
            out.push('\n');
        }
    }

    out
}

fn push_marker(out: &mut String, marker: &str) {
    out.push_str("  ");
    out.push_str(marker);
}

/// The word a person needs when a line is not plain `ok`. Empty when it is.
fn status_marker(status: Status) -> Vec<String> {
    match status {
        Status::Ok => Vec::new(),
        Status::Unauthenticated => vec!["auth!".to_string()],
        Status::RateLimited => vec!["⏳".to_string()],
        Status::Unavailable => vec!["!".to_string()],
        Status::Misconfigured => vec!["cfg!".to_string()],
    }
}

/// The used side, as the contract asks for (`42%`), rounded to one decimal place so a
/// provider's long float does not become a long column. Absent stays absent.
fn percent(value: Option<f64>) -> String {
    match value {
        Some(value) if value.is_finite() => {
            let rounded = (value * 10.0).round() / 10.0;
            if rounded.fract() == 0.0 {
                format!("{}%", rounded as i64)
            } else {
                format!("{rounded:.1}%")
            }
        }
        _ => "--".to_string(),
    }
}

/// The countdown for a recurring window, the span for an allowance.
fn reset_column(window: &Window, now: Timestamp) -> String {
    if window.kind == WindowKind::Allowance {
        return format!(
            "{} → {}",
            window
                .starts_at
                .map_or_else(|| "--".to_string(), |at| at.to_string()),
            window
                .expires_at
                .map_or_else(|| "--".to_string(), |at| at.to_string())
        );
    }

    match window.resets_at {
        Some(resets_at) => format_countdown(resets_at.as_second() - now.as_second()),
        None => "--".to_string(),
    }
}

/// Staleness in a shape a person reads at a glance: the largest whole unit only, so
/// twelve minutes of age reads `12m` and not `12m3s`.
fn format_age(seconds: i64) -> String {
    let seconds = seconds.max(0);
    if seconds >= 86_400 {
        format!("{}d", seconds / 86_400)
    } else if seconds >= 3_600 {
        format!("{}h", seconds / 3_600)
    } else if seconds >= 60 {
        format!("{}m", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

fn age_secs(snapshot: &Snapshot, now: Timestamp) -> Option<u64> {
    snapshot
        .observed_at
        .map(|observed| now.as_second().saturating_sub(observed.as_second()).max(0) as u64)
}

fn is_stale(age_secs: Option<u64>, ttl_secs: Option<u64>) -> bool {
    match (age_secs, ttl_secs) {
        (Some(age), Some(ttl)) => age > ttl,
        _ => false,
    }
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
        let age_secs = age_secs(snapshot, now);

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
            stale: is_stale(age_secs, ttl_secs),
            error: snapshot.error.as_ref().map(|error| ErrorWire {
                message: redact(&error.message),
            }),
        }
    }
}
