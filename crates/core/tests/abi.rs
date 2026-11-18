//! The JSON envelope as an ABI: a checked-in golden file plus the key sets.
//!
//! Two independent guards, on purpose. The golden file catches any change to the
//! bytes (field order included). The key lists catch a golden file that was edited
//! along with the code without anyone deciding that the contract changed. Both must
//! be updated deliberately, in the same commit, when `schema_version` grows.

use jiff::Timestamp;
use quorgi_core::domain::{
    AccountId, Amount, Anchor, Balance, ProviderId, ResetCard, ResetCards, Snapshot, Status, Unit,
    Window, WindowKind,
};
use quorgi_core::envelope::{SCHEMA_VERSION, render_json_at};

const GOLDEN: &str = include_str!("snapshots/envelope.v4.json");

const TOP_LEVEL_KEYS: [&str; 2] = ["schema_version", "accounts"];

/// Unchanged from v3: `held` is a new value of `status`, not a new key.
const ACCOUNT_KEYS: [&str; 13] = [
    "account",
    "provider",
    "status",
    "plan",
    "unlimited",
    "windows",
    "balances",
    "reset_cards",
    "observed_at",
    "source_time",
    "age_secs",
    "stale",
    "error",
];

const WINDOW_KEYS: [&str; 14] = [
    "id",
    "name",
    "primary",
    "kind",
    "duration_secs",
    "anchor",
    "starts_at",
    "resets_at",
    "expires_at",
    "used",
    "limit",
    "remaining",
    "used_percent",
    "remaining_percent",
];

fn at(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

fn snapshot() -> Snapshot {
    Snapshot {
        account: AccountId::new("codex-work"),
        provider: ProviderId::new("codex"),
        status: Status::Ok,
        plan: Some("pro".to_string()),
        windows: vec![
            Window {
                id: "5h".to_string(),
                name: "5h".to_string(),
                primary: true,
                kind: WindowKind::Recurring,
                duration_secs: Some(18_000),
                anchor: Some(Anchor::Rolling),
                starts_at: None,
                resets_at: Some(at("2026-11-13T01:00:00Z")),
                expires_at: None,
                used: Some(Amount {
                    value: 42.0,
                    unit: Unit::Tokens,
                }),
                limit: Some(Amount {
                    value: 100.0,
                    unit: Unit::Tokens,
                }),
                remaining: Some(Amount {
                    value: 58.0,
                    unit: Unit::Tokens,
                }),
                used_percent: Some(42.0),
                remaining_percent: Some(58.0),
            },
            Window {
                id: "bonus".to_string(),
                name: "Bonus".to_string(),
                primary: false,
                kind: WindowKind::Allowance,
                duration_secs: None,
                anchor: None,
                starts_at: Some(at("2026-11-13T00:00:00Z")),
                resets_at: None,
                expires_at: Some(at("2026-12-01T00:00:00Z")),
                used: None,
                limit: None,
                remaining: None,
                used_percent: None,
                remaining_percent: None,
            },
        ],
        balances: vec![Balance {
            value: 12.5,
            unit: Unit::Credits,
        }],
        unlimited: false,
        reset_cards: Some(ResetCards {
            count: 2,
            cards: Some(vec![
                ResetCard {
                    expires_at: Some(at("2026-12-01T00:00:00Z")),
                    status: "available".to_string(),
                },
                ResetCard {
                    expires_at: None,
                    status: "available".to_string(),
                },
            ]),
        }),
        observed_at: Some(at("2026-11-13T00:00:00Z")),
        source_time: Some(at("2026-11-12T23:59:58Z")),
        error: None,
    }
}

/// The key set, ordered so the comparison is about presence, not serialisation
/// order: byte order is the golden file's job.
fn keys(value: &serde_json::Value) -> Vec<String> {
    let mut keys: Vec<String> = value
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}

fn sorted<const N: usize>(names: [&str; N]) -> Vec<String> {
    let mut names: Vec<String> = names.iter().map(|name| (*name).to_string()).collect();
    names.sort();
    names
}

#[test]
fn the_envelope_bytes_are_the_checked_in_golden_file() {
    let rendered = render_json_at(&[snapshot()], at("2026-11-13T00:05:00Z"));

    assert_eq!(
        rendered,
        GOLDEN.trim_end(),
        "the envelope changed; if this is intentional, update schema_version and \
         crates/core/tests/snapshots/envelope.v4.json together"
    );
}

#[test]
fn the_golden_file_declares_the_one_schema_version_this_build_writes() {
    let value: serde_json::Value = serde_json::from_str(GOLDEN).expect("the golden file is JSON");

    assert_eq!(SCHEMA_VERSION, 4);
    assert_eq!(keys(&value), sorted(TOP_LEVEL_KEYS));
    assert_eq!(value["schema_version"], SCHEMA_VERSION);
}

#[test]
fn every_account_and_window_carries_exactly_the_contract_key_set() {
    let value: serde_json::Value = serde_json::from_str(GOLDEN).expect("the golden file is JSON");
    let accounts = value["accounts"].as_array().expect("accounts array");
    assert_eq!(accounts.len(), 1);

    assert_eq!(keys(&accounts[0]), sorted(ACCOUNT_KEYS));
    for window in accounts[0]["windows"].as_array().expect("windows array") {
        assert_eq!(keys(window), sorted(WINDOW_KEYS));
    }
}
