//! The envelope's derived fields: age is real, staleness still belongs to ticket 05.

use jiff::Timestamp;
use quorgi_core::domain::{AccountId, ProviderId, Snapshot, Status};
use quorgi_core::envelope::render_json_at;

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

#[test]
fn age_secs_is_measured_from_observed_at() {
    let now: Timestamp = "2026-11-13T00:10:00Z".parse().expect("now");
    let observed: Timestamp = "2026-11-13T00:08:00Z".parse().expect("observed");

    let value: serde_json::Value =
        serde_json::from_str(&render_json_at(&[snapshot(Some(observed))], now)).expect("json");

    assert_eq!(value["accounts"][0]["age_secs"], 120);
}

#[test]
fn a_never_observed_snapshot_has_no_age_and_is_not_stale() {
    let now: Timestamp = "2026-11-13T00:10:00Z".parse().expect("now");

    let value: serde_json::Value =
        serde_json::from_str(&render_json_at(&[snapshot(None)], now)).expect("json");

    assert_eq!(value["accounts"][0]["age_secs"], serde_json::Value::Null);
    assert_eq!(value["accounts"][0]["stale"], false);
}
