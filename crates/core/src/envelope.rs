//! What a surface reads: the versioned JSON envelope and the human text shape.
//!
//! The envelope has exactly two keys and each account object exactly thirteen, in a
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

use std::borrow::Borrow;

use jiff::Timestamp;
use serde::Serialize;

use crate::domain::{
    AccountId, Amount, Anchor, Balance, ProviderId, ResetCards, Snapshot, Status, Window,
    WindowKind,
};
use crate::freshness::Freshness;
use crate::normalise::{
    format_age, format_amount, format_countdown, format_percent, status_marker,
};
use crate::redact::redact;

/// The only version number this build writes. It grows, it never changes meaning.
///
/// 2: `balances` became an array (`[Balance]`, C31). The version moves with that
/// shape change even though the key set did not (C32).
/// 3: every account object carries `unlimited`, the provider saying spending is
/// uncapped. The key set grew, so the version moves with it (C32).
/// 4: `status` may be `held`, a refresh a precondition stopped before any provider was
/// asked (ADR-0012). The key set did not change, but a consumer comparing status
/// strings must know the value exists.
pub const SCHEMA_VERSION: u32 = 4;

/// `{"schema_version":4,"accounts":[...]}`, with age measured against `now` and no
/// TTL known, so nothing is reported as stale.
pub fn render_json_at<S: Borrow<Snapshot>>(snapshots: &[S], now: Timestamp) -> String {
    render_json_at_with(snapshots, now, |_| None)
}

/// The envelope with each account judged against its own current TTL.
///
/// `ttl_secs` is asked once per snapshot; `None` means this build does not know how
/// long the data stays fresh, and the account is reported as not stale.
pub fn render_json_at_with<S: Borrow<Snapshot>>(
    snapshots: &[S],
    now: Timestamp,
    ttl_secs: impl Fn(&Snapshot) -> Option<u64>,
) -> String {
    let envelope = Envelope {
        schema_version: SCHEMA_VERSION,
        accounts: snapshots
            .iter()
            .map(|snapshot| {
                let snapshot = snapshot.borrow();
                AccountWire::new(snapshot, now, ttl_secs(snapshot))
            })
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
/// codex-work  5h  58%  1h0m
/// codex-work  7d  29%  12h0m
/// codex-home  5h  58%  1h0m  auth!  ~12m
/// ```
///
/// Each line shows the **remaining** side, because that is the question the product
/// answers. An `Allowance` window shows its start and end instead of a countdown. A
/// value quorgi does not have is `--`, never a made-up zero.
///
/// An account with no windows gets the same line with its money answer in place of the
/// window columns, because that answer is all it has:
///
/// ```text
/// AnyRouter  $42.42
/// AnyRouter  unlimited
/// ```
///
/// A window-less account that reports neither still gets its bare name. The money
/// answer is not repeated for accounts that have windows: each of their lines is
/// already a window row, and the pane is where a balance sits beside them.
pub fn render_text_at_with<S: Borrow<Snapshot>>(
    snapshots: &[S],
    now: Timestamp,
    ttl_secs: impl Fn(&Snapshot) -> Option<u64>,
    label: impl Fn(&Snapshot) -> Option<String>,
) -> String {
    let mut out = String::new();

    for snapshot in snapshots {
        let snapshot = snapshot.borrow();
        let name = label(snapshot).unwrap_or_else(|| snapshot.account.as_str().to_string());
        let freshness = Freshness::measure(snapshot.observed_at, now, ttl_secs(snapshot));
        let mut markers: Vec<String> = status_marker(snapshot.status)
            .map(str::to_string)
            .into_iter()
            .collect();
        if freshness.stale
            && let Some(age) = freshness.age_secs
        {
            markers.push(format!("~{}", format_age(age as i64)));
        }

        // An account with nothing to show still gets one line: a status marker is
        // the only thing left to say, and silence would hide the failure entirely.
        // A window-less account's money answer takes the window columns: a bare name
        // reads as a refresh that fetched nothing, and for a prepaid site that answer
        // is the whole snapshot.
        if snapshot.windows.is_empty() {
            out.push_str(&name);
            if let Some(money) = money(snapshot) {
                out.push_str("  ");
                out.push_str(&money);
            }
            for marker in &markers {
                push_marker(&mut out, marker);
            }
            out.push('\n');
            continue;
        }

        for window in &snapshot.windows {
            out.push_str(&name);
            out.push_str("  ");
            // A provider-supplied name can quote anything it was sent; the redactor
            // only rewrites secret-shaped text, so our own ids pass unchanged.
            out.push_str(&redact(&window.name));
            out.push_str("  ");
            out.push_str(&percent(window.remaining_percent));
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
/// The remaining side, because the product answers "how much is left" (`58%`).
/// Absent stays absent.
fn percent(value: Option<f64>) -> String {
    format_percent(value).unwrap_or_else(|| "--".to_string())
}

/// What a window-less account has to say about its money: the balances it holds, in the
/// units the provider stated, or the provider's statement that it caps nothing. `None`
/// when it says neither, so the line stays a bare name.
fn money(snapshot: &Snapshot) -> Option<String> {
    let balances: Vec<String> = snapshot
        .balances
        .iter()
        .filter(|balance| balance.value.is_finite())
        .map(|balance| format_amount(balance.value, &balance.unit))
        .collect();

    if !balances.is_empty() {
        return Some(balances.join("  "));
    }

    snapshot.unlimited.then(|| "unlimited".to_string())
}

/// The countdown for a recurring window, the span for an allowance.
///
/// An allowance with only one end named prints that end: a granted quota usually has an
/// expiry and no start, and "until" is what "-- → date" was pretending to say. An
/// allowance naming neither end prints `--`, because there is no moment to wait for.
fn reset_column(window: &Window, now: Timestamp) -> String {
    if window.kind == WindowKind::Allowance {
        return match (window.starts_at, window.expires_at) {
            (Some(start), Some(end)) => format!("{start} → {end}"),
            (Some(at), None) | (None, Some(at)) => at.to_string(),
            (None, None) => "--".to_string(),
        };
    }

    match window.resets_at {
        Some(resets_at) => format_countdown(resets_at.as_second() - now.as_second()),
        None => "--".to_string(),
    }
}

#[derive(Debug, Serialize)]
struct Envelope<'a> {
    schema_version: u32,
    accounts: Vec<AccountWire<'a>>,
}

/// One account in the envelope. Field order is contractual.
///
/// Every provider-derived string — the plan name, a window id or name, a reset-card
/// status — leaves through the redactor here. A provider may echo whatever it was
/// sent, and this is the last point before bytes reach a surface.
#[derive(Debug, Serialize)]
struct AccountWire<'a> {
    account: &'a AccountId,
    provider: &'a ProviderId,
    status: Status,
    plan: Option<String>,
    unlimited: bool,
    windows: Vec<WindowWire<'a>>,
    balances: Vec<&'a Balance>,
    reset_cards: Option<ResetCardsWire>,
    observed_at: Option<Timestamp>,
    source_time: Option<Timestamp>,
    age_secs: Option<u64>,
    stale: bool,
    error: Option<ErrorWire>,
}

/// One window, with only the two provider-echoed strings rewritten.
#[derive(Debug, Serialize)]
struct WindowWire<'a> {
    id: String,
    name: String,
    primary: bool,
    kind: WindowKind,
    duration_secs: Option<u64>,
    anchor: Option<Anchor>,
    starts_at: Option<Timestamp>,
    resets_at: Option<Timestamp>,
    expires_at: Option<Timestamp>,
    used: Option<&'a Amount>,
    limit: Option<&'a Amount>,
    remaining: Option<&'a Amount>,
    used_percent: Option<f64>,
    remaining_percent: Option<f64>,
}

#[derive(Debug, Serialize)]
struct ResetCardsWire {
    count: u32,
    cards: Option<Vec<ResetCardWire>>,
}

#[derive(Debug, Serialize)]
struct ResetCardWire {
    expires_at: Option<Timestamp>,
    status: String,
}

/// The error as it leaves the process: a provider response may quote a credential,
/// so the message is rewritten here rather than trusted as stored.
#[derive(Debug, Serialize)]
struct ErrorWire {
    message: String,
}

impl<'a> AccountWire<'a> {
    fn new(snapshot: &'a Snapshot, now: Timestamp, ttl_secs: Option<u64>) -> Self {
        let freshness = Freshness::measure(snapshot.observed_at, now, ttl_secs);

        Self {
            account: &snapshot.account,
            provider: &snapshot.provider,
            status: snapshot.status,
            plan: snapshot.plan.as_deref().map(redact),
            unlimited: snapshot.unlimited,
            windows: snapshot.windows.iter().map(WindowWire::new).collect(),
            balances: snapshot.balances.iter().collect(),
            reset_cards: snapshot.reset_cards.as_ref().map(ResetCardsWire::new),
            observed_at: snapshot.observed_at,
            source_time: snapshot.source_time,
            age_secs: freshness.age_secs,
            // A snapshot that was never observed has no age, so it is not stale.
            stale: freshness.stale,
            error: snapshot.error.as_ref().map(|error| ErrorWire {
                message: redact(&error.message),
            }),
        }
    }
}

impl<'a> WindowWire<'a> {
    fn new(window: &'a Window) -> Self {
        Self {
            id: redact(&window.id),
            name: redact(&window.name),
            primary: window.primary,
            kind: window.kind,
            duration_secs: window.duration_secs,
            anchor: window.anchor,
            starts_at: window.starts_at,
            resets_at: window.resets_at,
            expires_at: window.expires_at,
            used: window.used.as_ref(),
            limit: window.limit.as_ref(),
            remaining: window.remaining.as_ref(),
            used_percent: window.used_percent,
            remaining_percent: window.remaining_percent,
        }
    }
}

impl ResetCardsWire {
    fn new(cards: &ResetCards) -> Self {
        Self {
            count: cards.count,
            cards: cards.cards.as_ref().map(|cards| {
                cards
                    .iter()
                    .map(|card| ResetCardWire {
                        expires_at: card.expires_at,
                        status: redact(&card.status),
                    })
                    .collect()
            }),
        }
    }
}
