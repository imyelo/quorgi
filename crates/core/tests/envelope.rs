//! The envelope's derived fields: age and staleness are computed at print time.

use jiff::Timestamp;
use quorgi_core::domain::{
    AccountId, Amount, Anchor, Balance, ErrorInfo, ProviderId, Snapshot, Status, Unit, Window,
    WindowKind,
};
use quorgi_core::envelope::{render_json_at, render_json_at_with, render_text_at_with};

fn snapshot(observed_at: Option<Timestamp>) -> Snapshot {
    Snapshot {
        account: AccountId::new("codex-work"),
        provider: ProviderId::new("codex"),
        status: Status::Unavailable,
        plan: None,
        windows: Vec::new(),
        balances: Vec::new(),
        unlimited: false,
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

#[test]
fn every_provider_echoed_string_leaves_the_process_redacted() {
    // Long, mixed case and alphanumeric: the shape the structural pass rewrites.
    let secret = "Ab3SecretTokenValue42zz";
    let mut snapshot = snapshot(Some(at("2026-11-13T00:00:00Z")));
    snapshot.status = Status::Ok;
    snapshot.plan = Some(secret.to_string());
    snapshot.windows = vec![Window {
        id: secret.to_string(),
        name: secret.to_string(),
        primary: true,
        kind: WindowKind::Recurring,
        duration_secs: Some(18_000),
        anchor: None,
        starts_at: None,
        resets_at: None,
        expires_at: None,
        used: None,
        limit: None,
        remaining: None,
        used_percent: Some(42.0),
        remaining_percent: Some(58.0),
    }];
    snapshot.reset_cards = Some(quorgi_core::domain::ResetCards {
        count: 1,
        cards: Some(vec![quorgi_core::domain::ResetCard {
            expires_at: None,
            status: secret.to_string(),
        }]),
    });

    let rendered = render_json_at(&[snapshot], at("2026-11-13T00:05:00Z"));
    let value: serde_json::Value = serde_json::from_str(&rendered).expect("json");
    let account = &value["accounts"][0];

    assert!(
        !rendered.contains(secret),
        "a provider-echoed value reached the envelope: {rendered}"
    );
    assert_eq!(account["plan"], "[redacted-token]");
    assert_eq!(account["windows"][0]["id"], "[redacted-token]");
    assert_eq!(account["windows"][0]["name"], "[redacted-token]");
    assert_eq!(
        account["reset_cards"]["cards"][0]["status"],
        "[redacted-token]"
    );
}

#[test]
fn an_ordinary_provider_string_passes_through_unchanged() {
    let mut snapshot = snapshot(Some(at("2026-11-13T00:00:00Z")));
    snapshot.status = Status::Ok;
    snapshot.plan = Some("pro".to_string());
    snapshot.windows = vec![Window {
        id: "5h".to_string(),
        name: "Code review".to_string(),
        primary: true,
        kind: WindowKind::Recurring,
        duration_secs: Some(18_000),
        anchor: None,
        starts_at: None,
        resets_at: None,
        expires_at: None,
        used: None,
        limit: None,
        remaining: None,
        used_percent: Some(42.0),
        remaining_percent: Some(58.0),
    }];

    let value: serde_json::Value =
        serde_json::from_str(&render_json_at(&[snapshot], at("2026-11-13T00:05:00Z")))
            .expect("json");
    let account = &value["accounts"][0];

    assert_eq!(account["plan"], "pro");
    assert_eq!(account["windows"][0]["id"], "5h", "a derived id is ours");
    assert_eq!(account["windows"][0]["name"], "Code review");
}

fn window(name: &str, used_percent: Option<f64>, resets_in_secs: i64, now: Timestamp) -> Window {
    Window {
        id: name.to_string(),
        name: name.to_string(),
        primary: true,
        kind: WindowKind::Recurring,
        duration_secs: None,
        anchor: Some(Anchor::Rolling),
        starts_at: None,
        resets_at: Some(Timestamp::from_second(now.as_second() + resets_in_secs).expect("reset")),
        expires_at: None,
        used: Some(Amount {
            value: used_percent.unwrap_or(0.0),
            unit: Unit::Tokens,
        }),
        limit: None,
        remaining: None,
        used_percent,
        remaining_percent: used_percent.map(|value| 100.0 - value),
    }
}

fn render(snapshot: &Snapshot, now: Timestamp, ttl_secs: Option<u64>) -> String {
    render_text_at_with(std::slice::from_ref(snapshot), now, |_| ttl_secs, |_| None)
}

#[test]
fn a_human_line_names_the_account_the_window_the_remaining_side_and_the_countdown() {
    let now = at("2026-11-13T00:00:00Z");
    let mut account = snapshot(Some(now));
    account.status = Status::Ok;
    account.windows = vec![
        window("5h", Some(42.0), 3_600, now),
        window("7d", Some(71.5), 43_200, now),
    ];

    assert_eq!(
        render(&account, now, None),
        "codex-work  5h  58%  1h0m\ncodex-work  7d  28.5%  12h0m\n"
    );
}

#[test]
fn a_missing_percentage_is_two_dashes_not_a_zero() {
    let now = at("2026-11-13T00:00:00Z");
    let mut account = snapshot(Some(now));
    account.status = Status::Ok;
    account.windows = vec![window("5h", None, 3_600, now)];

    assert_eq!(render(&account, now, None), "codex-work  5h  --  1h0m\n");
}

#[test]
fn a_window_without_a_reset_shows_no_countdown() {
    let now = at("2026-11-13T00:00:00Z");
    let mut account = snapshot(Some(now));
    account.status = Status::Ok;
    let mut only = window("usage", Some(10.0), 0, now);
    only.resets_at = None;
    only.remaining_percent = Some(90.0);
    account.windows = vec![only];

    assert_eq!(render(&account, now, None), "codex-work  usage  90%  --\n");
}

#[test]
fn an_allowance_shows_its_start_and_end_instead_of_a_countdown() {
    let now = at("2026-11-13T00:00:00Z");
    let mut account = snapshot(Some(now));
    account.status = Status::Ok;
    let mut allowance = window("allowance", Some(70.0), 0, now);
    allowance.kind = WindowKind::Allowance;
    allowance.resets_at = None;
    allowance.starts_at = Some(at("2026-11-13T00:00:00Z"));
    allowance.expires_at = Some(at("2026-12-01T00:00:00Z"));
    account.windows = vec![allowance];

    assert_eq!(
        render(&account, now, None),
        "codex-work  allowance  30%  2026-11-13T00:00:00Z → 2026-12-01T00:00:00Z\n"
    );
}

#[test]
fn every_failure_status_has_its_own_marker_and_a_reset_moment_reads_now() {
    let now = at("2026-11-13T00:00:00Z");
    let markers = [
        (Status::Unauthenticated, "auth!"),
        (Status::RateLimited, "⏳"),
        (Status::Unavailable, "!"),
        (Status::Misconfigured, "cfg!"),
    ];

    for (status, marker) in markers {
        let mut account = snapshot(Some(now));
        account.status = status;
        account.windows = vec![window("5h", Some(42.0), -30, now)];

        assert_eq!(
            render(&account, now, None),
            format!("codex-work  5h  58%  now  {marker}\n"),
            "{}",
            status.as_str()
        );
    }
}

#[test]
fn a_held_account_reads_hold_and_keeps_the_numbers_and_their_observation_time() {
    let observed = at("2026-11-13T00:00:00Z");
    let now = at("2026-11-13T00:30:00Z");
    let mut fresh = snapshot(Some(observed));
    fresh.status = Status::Ok;
    fresh.windows = vec![window("5h", Some(42.0), 3_600, now)];

    let held = Snapshot::held(
        &fresh,
        "public IP mismatch: got 198.51.100.4, want 203.0.113.7",
    );

    assert_eq!(held.status, Status::Held);
    assert_eq!(held.observed_at, Some(observed), "the read moment is kept");
    assert_eq!(held.windows.len(), fresh.windows.len(), "numbers are kept");
    assert_eq!(held.plan, fresh.plan);
    assert_eq!(
        held.error.as_ref().expect("the reason").message,
        "public IP mismatch: got 198.51.100.4, want 203.0.113.7"
    );

    assert_eq!(
        render(&held, now, Some(300)),
        "codex-work  5h  58%  1h0m  hold!  ~30m\n"
    );
}

#[test]
fn a_stale_account_trails_its_age_and_still_shows_the_last_numbers() {
    let now = at("2026-11-13T00:12:03Z");
    let observed = at("2026-11-13T00:00:00Z");
    let mut account = snapshot(Some(observed));
    account.status = Status::Unauthenticated;
    account.windows = vec![window("5h", Some(42.0), 3_600, now)];

    assert_eq!(
        render(&account, now, Some(300)),
        "codex-work  5h  58%  1h0m  auth!  ~12m\n"
    );
}

#[test]
fn an_unlimited_account_with_no_windows_says_so_instead_of_a_bare_name() {
    let now = at("2026-11-13T00:00:00Z");
    let mut account = snapshot(Some(now));
    account.status = Status::Ok;
    account.unlimited = true;

    assert_eq!(render(&account, now, None), "codex-work  unlimited\n");

    // Without the fact the line stays as it was: no windows is not the same claim as
    // no upper bound.
    account.unlimited = false;
    assert_eq!(render(&account, now, None), "codex-work\n");
}

#[test]
fn an_allowance_with_only_an_expiry_names_that_expiry_alone() {
    let now = at("2026-11-13T00:00:00Z");
    let mut account = snapshot(Some(now));
    account.status = Status::Ok;
    account.windows = vec![Window {
        id: "key".to_string(),
        name: "Key quota".to_string(),
        primary: true,
        kind: WindowKind::Allowance,
        duration_secs: None,
        anchor: None,
        starts_at: None,
        resets_at: None,
        expires_at: Some(at("2027-01-15T08:00:00Z")),
        used: None,
        limit: None,
        remaining: None,
        used_percent: Some(25.0),
        remaining_percent: Some(75.0),
    }];

    // "-- → date" would be an arrow with nothing to point from; the one end it has is
    // the whole answer.
    assert_eq!(
        render(&account, now, None),
        "codex-work  Key quota  75%  2027-01-15T08:00:00Z\n"
    );
}

#[test]
fn a_windowless_account_shows_its_balance_where_the_window_columns_would_be() {
    let now = at("2026-11-13T00:00:00Z");
    let mut account = snapshot(Some(now));
    account.status = Status::Ok;
    account.balances = vec![Balance {
        value: 42.424242,
        unit: Unit::Usd {
            currency: "USD".to_string(),
        },
    }];

    // A bare name would read as a refresh that fetched nothing, and for a prepaid site
    // the balance is the whole snapshot.
    assert_eq!(render(&account, now, None), "codex-work  $42.42\n");
}

#[test]
fn a_zero_in_a_currency_beside_money_is_not_a_second_amount() {
    // DeepSeek answers one row per currency, and an account that never bought
    // dollars still gets `USD 0.00` back. Two amounts with no words would read as
    // two components of one figure; the money the account holds is the yuan.
    let now = at("2026-11-13T00:00:00Z");
    let mut account = snapshot(Some(now));
    account.status = Status::Ok;
    account.balances = vec![
        Balance {
            value: 0.0,
            unit: Unit::Usd {
                currency: "USD".to_string(),
            },
        },
        Balance {
            value: 16.78,
            unit: Unit::Usd {
                currency: "CNY".to_string(),
            },
        },
    ];

    assert_eq!(render(&account, now, None), "codex-work  ¥16.78\n");
}

#[test]
fn a_wallet_spent_down_still_says_zero() {
    // With nothing left in any currency, the zero is the answer: hiding it would
    // read as a refresh that reported no money at all.
    let now = at("2026-11-13T00:00:00Z");
    let mut account = snapshot(Some(now));
    account.status = Status::Ok;
    account.balances = vec![Balance {
        value: 0.0,
        unit: Unit::Usd {
            currency: "CNY".to_string(),
        },
    }];

    assert_eq!(render(&account, now, None), "codex-work  ¥0.00\n");
}

#[test]
fn a_stale_account_that_has_never_shown_a_number_still_gets_a_line() {
    let now = at("2026-11-13T00:12:00Z");
    let observed = at("2026-11-13T00:00:00Z");
    let account = Snapshot {
        status: Status::Misconfigured,
        error: Some(ErrorInfo::new("credential file is not configured")),
        ..snapshot(Some(observed))
    };

    assert_eq!(render(&account, now, Some(300)), "codex-work  cfg!  ~12m\n");
}
