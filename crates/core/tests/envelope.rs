//! The envelope's derived fields: age and staleness are computed at print time.

use jiff::Timestamp;
use quorgi_core::domain::{AccountId, ProviderId, Snapshot, Status};
use quorgi_core::envelope::{render_json_at, render_json_at_with};

fn snapshot(observed_at: Option<Timestamp>) -> Snapshot {
    Snapshot {
        account: AccountId::new("codex-work"),
        provider: ProviderId::new("codex"),
        status: Status::Unavailable,
        plan: None,
        windows: Vec::new(),
        balance: None,
        reset_cards: None,
        observed_at,
        source_time: None,
        error: None,
    }
}

fn at(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

#[test]
fn age_secs_is_measured_from_observed_at() {
    let now = at("2026-11-13T00:10:00Z");
    let observed = at("2026-11-13T00:08:00Z");

    let value: serde_json::Value =
        serde_json::from_str(&render_json_at(&[snapshot(Some(observed))], now)).expect("json");

    assert_eq!(value["accounts"][0]["age_secs"], 120);
}

#[test]
fn a_never_observed_snapshot_has_no_age_and_is_not_stale() {
    let now = at("2026-11-13T00:10:00Z");

    let value: serde_json::Value =
        serde_json::from_str(&render_json_at(&[snapshot(None)], now)).expect("json");

    assert_eq!(value["accounts"][0]["age_secs"], serde_json::Value::Null);
    assert_eq!(value["accounts"][0]["stale"], false);
}

#[test]
fn a_ttl_turns_old_data_into_stale_data() {
    let observed = at("2026-11-13T00:00:00Z");
    let render = |now: &str| -> serde_json::Value {
        serde_json::from_str(&render_json_at_with(
            &[snapshot(Some(observed))],
            at(now),
            |_| Some(300),
        ))
        .expect("json")
    };

    assert_eq!(
        render("2026-11-13T00:05:00Z")["accounts"][0]["stale"],
        false
    );
    assert_eq!(render("2026-11-13T00:05:01Z")["accounts"][0]["stale"], true);
    assert_eq!(
        render("2026-11-13T00:05:01Z")["accounts"][0]["age_secs"],
        301
    );
}

#[test]
fn without_a_known_ttl_a_snapshot_is_not_called_stale() {
    let observed = at("2026-11-13T00:00:00Z");

    let value: serde_json::Value = serde_json::from_str(&render_json_at_with(
        &[snapshot(Some(observed))],
        at("2027-01-01T00:00:00Z"),
        |_| None,
    ))
    .expect("json");

    assert_eq!(value["accounts"][0]["stale"], false);
    assert!(value["accounts"][0]["age_secs"].as_u64().unwrap() > 0);
}

#[test]
fn an_error_message_leaves_the_process_with_its_identifiers_rewritten() {
    let mut failed = snapshot(None);
    failed.status = Status::Unauthenticated;
    failed.error = Some(quorgi_core::domain::ErrorInfo::new(format!(
        "rejected {} for user@example.com",
        "eyJhbGciOiJub25lIn0.eyJzdWIiOiIxIn0.c2lnbmF0dXJl"
    )));

    let value: serde_json::Value =
        serde_json::from_str(&render_json_at(&[failed], at("2026-11-13T00:00:00Z"))).expect("json");
    let message = value["accounts"][0]["error"]["message"]
        .as_str()
        .expect("an error message");

    assert!(message.contains("[redacted-token]"), "{message}");
    assert!(message.contains("[redacted-email]"), "{message}");
    assert!(!message.contains("eyJhbGci"), "{message}");
    assert!(!message.contains("user@example.com"), "{message}");
}
