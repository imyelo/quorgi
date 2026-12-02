//! Adapter behaviour against synthetic fixture responses.
//!
//! Each case asserts what the adapter produced and which requests were actually made.
//! A refresh issues one request without reset-card detail, two with it.
//!
//! The adapter is handed a credential core already resolved and returns provider data
//! or a failure, so the helpers below do what the CLI and the coordinator do around
//! it: resolve the credential, then merge the answer with the previous snapshot. That
//! merge is tested where it lives, in `crates/core/tests/coordination.rs`.

// The shared replay harness serves every adapter's cases; this file uses part of it.
#[allow(dead_code)]
mod support;

use std::path::Path;

use jiff::Timestamp;
use quorgi_core::credential;
use quorgi_core::domain::{Account, Amount, Failure, Observation, Snapshot, Status, Unit};
use quorgi_providers::FetchContext;
use quorgi_providers::codex;
use quorgi_providers::http::{HttpClient, HttpError, HttpResponse};
use tempfile::TempDir;

use support::{Replay, Scenario};

/// A secret store that never exists: these accounts use a file or an environment
/// variable, so `kind = "secret"` is not in play here.
const NO_SECRETS: &str = "/nonexistent/quorgi-test-secrets.toml";

fn now() -> Timestamp {
    "2026-11-13T00:00:00Z".parse().expect("timestamp")
}

fn at(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

/// One refresh attempt, composed the way the CLI composes it: core resolves the
/// credential, the adapter fetches and normalises.
fn attempt(
    account: &Account,
    http: &dyn HttpClient,
    now: Timestamp,
) -> Result<Observation, Failure> {
    let credential = credential::resolve(&account.credential, Path::new(NO_SECRETS), now)?;
    let context = FetchContext {
        http,
        now,
        credential: &credential,
    };
    codex::fetch(account, &context)
}

/// The snapshot the coordinator would store for one attempt: on success the new
/// values, on failure the previous ones plus what the attempt learned.
fn merged(
    account: &Account,
    previous: &Snapshot,
    http: &dyn HttpClient,
    now: Timestamp,
) -> Snapshot {
    match attempt(account, http, now) {
        Ok(observation) => Snapshot::observed(account, now, observation),
        Err(failure) => Snapshot::failed(previous, failure),
    }
}

struct Run {
    snapshot: Snapshot,
    replay: Replay,
    #[allow(dead_code)]
    account: Account,
}

fn run(scenario_name: &str) -> Run {
    let scenario = Scenario::load(scenario_name);
    let account = scenario.account();
    let previous = Snapshot::unrefreshed(&account);
    let replay = scenario.replay();
    let snapshot = merged(&account, &previous, &replay, now());

    Run {
        snapshot,
        replay,
        account,
    }
}

fn run_with_base(scenario_name: &str, base: &str) -> Run {
    let scenario = Scenario::load(scenario_name);
    let account = scenario.account_with_base(base);
    let previous = Snapshot::unrefreshed(&account);
    let replay = scenario.replay();
    let snapshot = merged(&account, &previous, &replay, now());

    Run {
        snapshot,
        replay,
        account,
    }
}

/// Runs one refresh on top of an earlier snapshot, as a later refresh does.
fn run_after(scenario_name: &str, previous: Snapshot) -> Run {
    let scenario = Scenario::load(scenario_name);
    let account = scenario.account();
    let replay = scenario.replay();
    let snapshot = merged(&account, &previous, &replay, now());

    Run {
        snapshot,
        replay,
        account,
    }
}

// ADP-01
#[test]
fn a_full_response_becomes_windows_balance_and_cards() {
    let run = run("ok-full");
    let snapshot = &run.snapshot;

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(snapshot.plan.as_deref(), Some("pro"));
    assert!(snapshot.error.is_none());

    assert_eq!(snapshot.windows.len(), 2);
    let primary = &snapshot.windows[0];
    assert_eq!(primary.id, "5h");
    assert!(primary.primary);
    assert_eq!(primary.duration_secs, Some(18_000));
    assert_eq!(primary.resets_at, Some(at("2026-11-13T01:00:00Z")));

    let secondary = &snapshot.windows[1];
    assert_eq!(secondary.id, "7d");
    assert!(!secondary.primary);
    assert_eq!(secondary.duration_secs, Some(604_800));
    assert_eq!(secondary.resets_at, Some(at("2026-11-13T12:00:00Z")));

    let balance = snapshot.balances.first().expect("balance");
    assert_eq!(balance.value, 12.5);
    assert_eq!(balance.unit, Unit::Credits);

    let cards = snapshot.reset_cards.as_ref().expect("reset cards");
    assert_eq!(cards.count, 2);
    let cards = cards.cards.as_ref().expect("card detail");
    assert_eq!(cards.len(), 2);

    assert_eq!(snapshot.observed_at, Some(now()));
    assert_eq!(snapshot.source_time, Some(at("2026-11-12T23:59:30Z")));
    assert_eq!(run.replay.requests().len(), 2);
}

// ADP-02
#[test]
fn the_requests_carry_the_token_the_account_id_and_a_quorgi_user_agent() {
    let run = run("ok-full");
    let requests = run.replay.requests();

    assert_eq!(requests.len(), 2);
    let request = &requests[0];
    assert_eq!(request.url, "https://chatgpt.com/backend-api/wham/usage");
    assert_eq!(
        request.header_value("Authorization"),
        Some("Bearer redacted-access-token")
    );
    assert_eq!(
        request.header_value("ChatGPT-Account-ID"),
        Some("00000000-0000-4000-8000-000000000000")
    );
    assert!(
        request
            .header_value("User-Agent")
            .is_some_and(|agent| agent.starts_with("quorgi/")),
        "headers: {:?}",
        request.headers
    );

    let detail = &requests[1];
    assert_eq!(
        detail.url,
        "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits"
    );
    assert_eq!(
        detail.header_value("Authorization"),
        Some("Bearer redacted-access-token")
    );
    assert_eq!(
        detail.header_value("ChatGPT-Account-ID"),
        Some("00000000-0000-4000-8000-000000000000")
    );
    assert_eq!(
        detail.header_value("User-Agent"),
        request.header_value("User-Agent")
    );
}

// ADP-03
#[test]
fn the_official_host_keeps_backend_api_and_a_relay_gets_the_relay_path() {
    let official = run_with_base("ok-full", "https://chat.openai.com/backend-api");
    let requests = official.replay.requests();
    assert_eq!(
        requests[0].url,
        "https://chat.openai.com/backend-api/wham/usage"
    );
    assert_eq!(
        requests[1].url,
        "https://chat.openai.com/backend-api/wham/rate-limit-reset-credits"
    );

    let relay = run_with_base("ok-full", "https://relay.example.com");
    let requests = relay.replay.requests();
    assert_eq!(requests[0].url, "https://relay.example.com/api/codex/usage");
    assert_eq!(
        requests[1].url,
        "https://relay.example.com/api/codex/rate-limit-reset-credits"
    );
}

// ADP-04
#[test]
fn a_null_plan_leaves_plan_empty_and_data_intact() {
    let run = run("ok-null-plan");

    assert_eq!(run.snapshot.status, Status::Ok);
    assert!(run.snapshot.plan.is_none());
    assert_eq!(run.snapshot.windows.len(), 2);
    assert!(!run.snapshot.balances.is_empty());
}

// ADP-05
#[test]
fn an_unknown_plan_is_passed_through_without_complaint() {
    let run = run("ok-unknown-plan");

    assert_eq!(run.snapshot.status, Status::Ok);
    assert_eq!(run.snapshot.plan.as_deref(), Some("quantum-max"));
    assert!(run.snapshot.error.is_none());
}

// ADP-06
#[test]
fn a_null_rate_limit_means_no_windows_but_keeps_the_rest() {
    let run = run("ok-null-rate-limit");

    assert!(run.snapshot.windows.is_empty());
    assert!(!run.snapshot.balances.is_empty());
    assert_eq!(
        run.snapshot.reset_cards.as_ref().map(|cards| cards.count),
        Some(2)
    );
    assert_eq!(run.snapshot.status, Status::Ok);
}

// ADP-07
#[test]
fn a_null_used_percent_stays_null_instead_of_becoming_zero() {
    let run = run("ok-null-used-percent");
    let primary = &run.snapshot.windows[0];

    assert_eq!(primary.id, "5h");
    assert_eq!(primary.resets_at, Some(at("2026-11-13T01:00:00Z")));
    assert_eq!(primary.used_percent, None);
    assert_eq!(primary.remaining_percent, None);
}

// ADP-08
#[test]
fn a_null_secondary_window_leaves_only_the_primary() {
    let run = run("ok-null-secondary");

    assert_eq!(run.snapshot.windows.len(), 1);
    assert!(run.snapshot.windows[0].primary);
    assert_eq!(run.snapshot.windows[0].id, "5h");
}

// ADP-09
#[test]
fn additional_limits_become_named_windows_with_a_dedupe_suffix() {
    let run = run("ok-additional-limits");
    let windows = &run.snapshot.windows;

    assert_eq!(windows.len(), 4);
    let ids: Vec<&str> = windows.iter().map(|window| window.id.as_str()).collect();
    assert_eq!(ids, ["5h", "7d", "code-review", "5h-2"]);
    assert_eq!(windows[2].name, "Code review");
    assert!(!windows[2].primary);
    assert!(!windows[3].primary);
}

// ADP-10
#[test]
fn additional_limits_may_be_null_or_empty_without_placeholders() {
    for name in ["ok-null-additional", "ok-empty-additional"] {
        let run = run(name);
        assert_eq!(run.snapshot.windows.len(), 2, "{name}");
        assert_eq!(run.snapshot.status, Status::Ok, "{name}");
    }
}

// ADP-11
#[test]
fn unlimited_credits_suppress_the_balance() {
    let run = run("ok-unlimited");

    assert_eq!(run.snapshot.status, Status::Ok);
    assert!(run.snapshot.balances.is_empty());
}

// ADP-12
#[test]
fn null_credits_leave_no_balance() {
    let run = run("ok-null-credits");

    assert!(run.snapshot.balances.is_empty());
    assert_eq!(run.snapshot.windows.len(), 2);
}

// ADP-13
#[test]
fn credit_values_are_kept_exactly() {
    let small = run("ok-unit-small");
    assert_eq!(
        small.snapshot.balances.first().map(|balance| balance.value),
        Some(0.001)
    );

    let large = run("ok-unit-large");
    assert_eq!(
        large.snapshot.balances.first().map(|balance| balance.value),
        Some(1_500_000_000.0)
    );
    assert_eq!(
        large.snapshot.balances.first().map(|balance| &balance.unit),
        Some(&Unit::Credits)
    );
}

// ADP-14
#[test]
fn reset_card_detail_carries_expiry_and_raw_status() {
    let run = run("ok-reset-cards");

    assert_eq!(run.snapshot.status, Status::Ok);
    assert!(run.snapshot.error.is_none());

    let reset_cards = run.snapshot.reset_cards.as_ref().expect("reset cards");
    assert_eq!(reset_cards.count, 2);
    let cards = reset_cards.cards.as_ref().expect("card detail");
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0].expires_at, Some(at("2026-12-01T00:00:00Z")));
    assert_eq!(cards[0].status, "available");
    assert_eq!(
        cards[1].expires_at, None,
        "a null expiry means it never expires"
    );
    assert_eq!(cards[1].status, "available");

    assert_eq!(run.replay.requests().len(), 2);
}

// ADP-15
#[test]
fn a_failed_detail_call_keeps_the_count_and_leaves_the_cards_unknown() {
    let previous = run("ok-full").snapshot;
    assert!(
        previous
            .reset_cards
            .as_ref()
            .and_then(|cards| cards.cards.as_ref())
            .is_some(),
        "the earlier refresh did have detail"
    );

    let run = run_after("reset-cards-500", previous);
    let snapshot = &run.snapshot;

    assert_eq!(snapshot.status, Status::Ok);
    assert!(snapshot.error.is_none());
    let cards = snapshot.reset_cards.as_ref().expect("reset cards");
    assert_eq!(cards.count, 2);
    assert!(
        cards.cards.is_none(),
        "a failed detail call means unknown detail, not the previous cards"
    );

    let requests = run.replay.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].url,
        "https://chatgpt.com/backend-api/wham/rate-limit-reset-credits"
    );
}

// ADP-16
#[test]
fn an_empty_detail_list_is_distinct_from_a_failed_detail_call() {
    let run = run("ok-empty-reset-cards");

    assert_eq!(run.snapshot.status, Status::Ok);
    let cards = run.snapshot.reset_cards.as_ref().expect("reset cards");
    assert_eq!(cards.count, 2);
    assert_eq!(
        cards.cards.as_ref().map(Vec::len),
        Some(0),
        "an empty list is known detail, not a failure"
    );
}

#[test]
fn a_detail_timeout_or_malformed_body_degrades_to_the_count_only() {
    let scenario = Scenario::load("ok-full");
    let account = scenario.account();
    let previous = Snapshot::unrefreshed(&account);

    let failures = [
        Err(HttpError::Timeout),
        Ok(HttpResponse::new(200, "not json")),
    ];

    for failure in failures {
        let replay = Replay::new(vec![
            Ok(HttpResponse::new(200, scenario.body.clone())),
            failure,
        ]);
        let snapshot = merged(&account, &previous, &replay, now());

        assert_eq!(snapshot.status, Status::Ok);
        assert!(snapshot.error.is_none());
        let cards = snapshot.reset_cards.as_ref().expect("reset cards");
        assert_eq!(cards.count, 2);
        assert!(cards.cards.is_none());
        assert_eq!(replay.requests().len(), 2);
    }
}

// ADP-30
#[test]
fn provider_counts_are_kept_with_an_unknown_unit() {
    let run = run("ok-amounts");
    let windows = &run.snapshot.windows;

    let primary = &windows[0];
    assert_eq!(
        primary.used,
        Some(Amount {
            value: 250_000.0,
            unit: Unit::Unknown
        }),
        "the provider's raw count survives without an invented unit"
    );
    assert_eq!(
        primary.limit,
        Some(Amount {
            value: 1_000_000.0,
            unit: Unit::Unknown
        })
    );
    assert_eq!(
        primary.remaining, None,
        "remaining is not derived from used and limit"
    );
    assert_eq!(primary.used_percent, Some(25.0));

    let secondary = &windows[1];
    assert_eq!(
        secondary.used_percent,
        Some(70.0),
        "percentages still derive"
    );
    assert_eq!(
        secondary.remaining_percent,
        Some(30.0),
        "percentages still derive"
    );
    assert_eq!(
        secondary.limit,
        Some(Amount {
            value: 100.0,
            unit: Unit::Unknown
        })
    );
}

// A count of zero means there is nothing to detail: the refresh stops after the
// usage request, and the known-empty list is reported as such.
#[test]
fn a_zero_card_count_skips_the_detail_request() {
    let run = run("ok-zero-reset-cards");

    assert_eq!(run.snapshot.status, Status::Ok);
    let cards = run.snapshot.reset_cards.as_ref().expect("reset cards");
    assert_eq!(cards.count, 0);
    assert_eq!(
        cards.cards.as_ref().map(Vec::len),
        Some(0),
        "zero is knowledge: there are no cards"
    );
    assert_eq!(
        run.replay.requests().len(),
        1,
        "no detail request when nothing is available"
    );
}

// One card with an unreadable expiry is dropped on its own; the count is what the
// provider reported, and the other cards keep their detail.
#[test]
fn one_unreadable_expiry_drops_only_that_card() {
    let run = run("ok-partly-bad-reset-cards");

    let cards = run.snapshot.reset_cards.as_ref().expect("reset cards");
    assert_eq!(cards.count, 3, "the reported count is kept as sent");
    let detail = cards.cards.as_ref().expect("the list survives");

    assert_eq!(detail.len(), 2, "only the unreadable card is dropped");
    assert_eq!(detail[0].expires_at, Some(at("2026-12-01T00:00:00Z")));
    assert_eq!(
        detail[1].expires_at, None,
        "a null expiry still means it never expires"
    );
}

// ADP-26
#[test]
fn fields_outside_the_contract_do_not_create_keys_or_windows() {
    let run = run("ok-full");
    let value = serde_json::to_value(&run.snapshot).expect("snapshot json");

    assert_eq!(run.snapshot.windows.len(), 2);
    assert_eq!(run.snapshot.status, Status::Ok);
    assert!(value.get("spend_control").is_none());
    assert!(value.get("rate_limit_reached_type").is_none());
}

// ADP-27
#[test]
fn an_empty_response_is_a_successful_empty_snapshot() {
    let run = run("ok-all-null");

    assert_eq!(run.snapshot.status, Status::Ok);
    assert!(run.snapshot.windows.is_empty());
    assert!(run.snapshot.balances.is_empty());
    assert!(run.snapshot.reset_cards.is_none());
    assert_eq!(run.replay.requests().len(), 1);
}

// ADP-28
#[test]
fn numeric_fields_sent_as_strings_are_read_as_numbers() {
    let run = run("ok-string-numbers");
    let snapshot = &run.snapshot;

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(snapshot.plan.as_deref(), Some("pro"));
    assert!(snapshot.error.is_none());

    assert_eq!(snapshot.windows.len(), 3);
    let primary = &snapshot.windows[0];
    assert_eq!(primary.id, "5h");
    assert_eq!(primary.duration_secs, Some(18_000));
    assert_eq!(primary.used_percent, Some(42.5));
    assert_eq!(
        primary.remaining_percent,
        Some(57.5),
        "a string percentage is a percentage, not an unknown"
    );
    assert_eq!(primary.resets_at, Some(at("2025-11-13T01:00:00Z")));

    let secondary = &snapshot.windows[1];
    assert_eq!(secondary.duration_secs, Some(604_800));
    assert_eq!(secondary.used_percent, Some(71.0));

    assert_eq!(
        snapshot.balances.first().map(|balance| balance.value),
        Some(12.5),
        "a string balance is the balance"
    );
    assert_eq!(
        snapshot.reset_cards.as_ref().map(|cards| cards.count),
        Some(2)
    );
}

// ADP-29
#[test]
fn an_unreadable_numeric_field_is_unknown_not_a_failed_body() {
    let run = run("ok-string-numbers");
    let broken = run
        .snapshot
        .windows
        .iter()
        .find(|window| window.name == "Broken")
        .expect("the additional window is kept");

    assert_eq!(run.snapshot.status, Status::Ok);
    assert_eq!(broken.duration_secs, None);
    assert_eq!(broken.used_percent, None);
    assert_eq!(broken.remaining_percent, None);
    assert_eq!(broken.resets_at, None);
    assert_eq!(run.snapshot.windows.len(), 3, "the window itself survives");
}

// A file credential without a token is misconfigured and never reaches the network.
#[test]
fn a_credential_without_a_token_is_misconfigured_and_sends_nothing() {
    let run = run("auth-missing-token");

    assert_eq!(run.snapshot.status, Status::Misconfigured);
    assert!(run.replay.requests().is_empty());
    let message = &run.snapshot.error.as_ref().expect("error").message;
    assert!(message.contains("auth.json"), "{message}");
}

#[test]
fn a_corrupt_credential_is_misconfigured_and_sends_nothing() {
    let run = run("auth-corrupt-json");

    assert_eq!(run.snapshot.status, Status::Misconfigured);
    assert!(run.replay.requests().is_empty());
    let message = &run.snapshot.error.as_ref().expect("error").message;
    assert!(message.contains("auth.json"), "{message}");
}

#[test]
fn an_unreadable_credential_path_is_misconfigured() {
    let scenario = Scenario::load("ok-full");
    let mut account = scenario.account();
    account.credential.name = Some("/nonexistent/quorgi-test-auth.json".to_string());
    let previous = Snapshot::unrefreshed(&account);
    let replay = scenario.replay();

    let snapshot = merged(&account, &previous, &replay, now());

    assert_eq!(snapshot.status, Status::Misconfigured);
    assert!(replay.requests().is_empty());
}

// Any non-2xx is unavailable; 401, 429 and timeouts are the cases below.
#[test]
fn a_non_2xx_response_is_unavailable_with_a_short_message() {
    let run = run("http-500");

    assert_eq!(run.snapshot.status, Status::Unavailable);
    let message = &run.snapshot.error.as_ref().expect("error").message;
    assert!(message.contains("HTTP 500"), "{message}");
    assert!(message.contains("internal error"), "{message}");
    assert!(message.chars().count() <= 200, "{message}");
    assert_eq!(
        run.replay.requests().len(),
        1,
        "a failed usage call never asks for detail"
    );
}

/// A 500 on the usage call: the adapter reports the failure and never asks for detail.
/// Keeping the previous numbers on top of that is the coordinator's job, covered in
/// `crates/core/tests/coordination.rs`.
#[test]
fn a_failed_usage_call_classifies_the_failure_without_erasing_anything() {
    let good = run("ok-full");

    let scenario = Scenario::load("http-500");
    let account = scenario.account();
    let replay = scenario.replay();
    let failed_snapshot = merged(
        &account,
        &good.snapshot,
        &replay,
        at("2026-11-13T01:00:00Z"),
    );

    assert_eq!(failed_snapshot.status, Status::Unavailable);
    assert!(failed_snapshot.error.is_some());
}

#[test]
fn a_timeout_is_unavailable_and_does_not_leak_the_token() {
    let scenario = Scenario::load("ok-full");
    let account = scenario.account();
    let previous = Snapshot::unrefreshed(&account);
    let replay = Replay::failing(HttpError::Timeout);

    let snapshot = merged(&account, &previous, &replay, now());

    assert_eq!(snapshot.status, Status::Unavailable);
    let message = &snapshot.error.as_ref().expect("error").message;
    assert_eq!(message, "request timed out");
    assert!(!message.contains("redacted-access-token"));
}

#[test]
fn an_error_body_is_redacted_and_truncated() {
    let scenario = Scenario::load("ok-full");
    let account = scenario.account();
    let previous = Snapshot::unrefreshed(&account);
    let body = format!(
        "{{\"error\":\"bad token redacted-access-token for user@example.com with Bearer {} {}\"}}",
        "eyJhbGciOiJub25lIn0.payload.signature",
        "x".repeat(2_000)
    );
    let replay = Replay::new(vec![Ok(HttpResponse::new(401, body))]);

    let snapshot = merged(&account, &previous, &replay, now());
    let message = &snapshot.error.as_ref().expect("error").message;

    assert_eq!(snapshot.status, Status::Unauthenticated);
    assert!(message.chars().count() <= 200, "{}", message.len());
    assert!(!message.contains("redacted-access-token"), "{message}");
    assert!(!message.contains("user@example.com"), "{message}");
    assert!(!message.contains("eyJhbGci"), "{message}");
}

/// A refresh on top of an earlier one, one hour later: the account and its replay,
/// with the earlier snapshot as the merge base.
fn run_later(scenario_name: &str, earlier: &Run) -> Run {
    let scenario = Scenario::load(scenario_name);
    let account = earlier.account.clone();
    let replay = scenario.replay();
    let snapshot = merged(
        &account,
        &earlier.snapshot,
        &replay,
        at("2026-11-13T01:00:00Z"),
    );

    Run {
        snapshot,
        replay,
        account,
    }
}

/// A credential file written for one test, kept alive by the returned directory.
fn credential(dir: &TempDir, body: &str) -> Account {
    let path = dir.path().join("auth.json");
    std::fs::write(&path, body).expect("write credential");
    let scenario = Scenario::load("ok-full");
    let mut account = scenario.account();
    account.credential.name = Some(path.display().to_string());
    account
}

fn payload(exp: i64) -> String {
    format!(r#"{{"exp":{exp}}}"#)
}

/// A JWT of the real shape: three segments with `exp` in the payload.
fn synthetic_jwt(exp: i64) -> String {
    format!(
        "eyJhbGciOiJub25lIn0.{}.c2lnbmF0dXJl",
        base64url_encode(payload(exp).as_bytes())
    )
}

fn base64url_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let value = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(value >> 18 & 63) as usize] as char);
        out.push(ALPHABET[(value >> 12 & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(value >> 6 & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(value & 63) as usize] as char);
        }
    }
    out
}

// ADP-17
#[test]
fn adp_17_a_401_naming_token_expired_is_unauthenticated() {
    let earlier = run("ok-full");
    let later = run_later("auth-401-token-expired", &earlier);
    let snapshot = &later.snapshot;

    assert_eq!(snapshot.status, Status::Unauthenticated);
    let message = &snapshot.error.as_ref().expect("error").message;
    assert!(
        message.contains("token_expired") || message.contains("401"),
        "{message}"
    );
    assert_eq!(
        later.replay.requests().len(),
        1,
        "a failed usage call never asks for reset-card detail"
    );
}

// ADP-18
#[test]
fn adp_18_a_401_without_a_code_is_still_unauthenticated() {
    let earlier = run("ok-full");
    let later = run_later("auth-401-generic", &earlier);

    assert_eq!(later.snapshot.status, Status::Unauthenticated);
    assert!(later.snapshot.error.is_some());
    assert_eq!(later.replay.requests().len(), 1);
}

// ADP-19
#[test]
fn adp_19_a_429_is_rate_limited_and_retry_after_is_not_data() {
    let earlier = run("ok-full");
    let later = run_later("rate-limited-429", &earlier);
    let snapshot = &later.snapshot;

    assert_eq!(snapshot.status, Status::RateLimited);
    assert_eq!(later.replay.requests().len(), 1);

    let message = &snapshot.error.as_ref().expect("error").message;
    assert!(!message.contains("120"), "{message}");
    assert!(
        !message.to_ascii_lowercase().contains("retry-after"),
        "{message}"
    );
    let json = serde_json::to_string(snapshot).expect("json");
    assert!(!json.contains("Retry-After"), "{json}");
}

// ADP-20
#[test]
fn adp_20_an_expired_jwt_is_unauthenticated_with_zero_requests() {
    let directory = TempDir::new().expect("temp dir");
    let expired = synthetic_jwt(now().as_second() - 60);
    let account = credential(
        &directory,
        &format!(r#"{{"tokens":{{"access_token":"{expired}"}}}}"#),
    );
    let previous = Snapshot::unrefreshed(&account);
    let replay = Scenario::load("ok-full").replay();

    let snapshot = merged(&account, &previous, &replay, now());

    assert_eq!(snapshot.status, Status::Unauthenticated);
    assert!(snapshot.error.is_some());
    assert!(replay.requests().is_empty(), "an expired token is not sent");
}

// ADP-21, second half of the pair: the message names the path, never the content.
#[test]
fn adp_21_a_credential_that_cannot_be_read_names_the_path_and_nothing_else() {
    let scenario = Scenario::load("ok-full");
    let directory = TempDir::new().expect("temp dir");
    let path = directory.path().join("auth.json");

    for body in ["{\"tokens\":{", "{\"tokens\":{\"account_id\":\"x\"}}"] {
        std::fs::write(&path, body).expect("write credential");
        let mut account = scenario.account();
        account.credential.name = Some(path.display().to_string());
        let previous = Snapshot::unrefreshed(&account);
        let replay = scenario.replay();

        let snapshot = merged(&account, &previous, &replay, now());

        assert_eq!(snapshot.status, Status::Misconfigured);
        assert!(replay.requests().is_empty(), "a bad credential is not sent");
        let message = &snapshot.error.as_ref().expect("error").message;
        assert!(
            message.contains(&path.display().to_string()),
            "the path is needed for diagnosis: {message}"
        );
        assert!(!message.contains("tokens"), "no file content: {message}");
    }
}

// ADP-22
#[test]
fn adp_22_a_missing_account_id_only_drops_that_header() {
    let directory = TempDir::new().expect("temp dir");
    let account = credential(
        &directory,
        r#"{"tokens":{"access_token":"redacted-access-token"}}"#,
    );
    let previous = Snapshot::unrefreshed(&account);
    let replay = Scenario::load("ok-full").replay();

    let snapshot = merged(&account, &previous, &replay, now());

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(snapshot.windows.len(), 2);
    let requests = replay.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.header_value("ChatGPT-Account-ID"), None);
        assert_eq!(
            request.header_value("Authorization"),
            Some("Bearer redacted-access-token")
        );
        assert!(request.header_value("User-Agent").is_some());
    }
}

// ADP-23
#[test]
fn adp_23_an_html_proxy_page_is_unavailable_and_truncated() {
    let earlier = run("ok-full");
    let later = run_later("not-json", &earlier);
    let snapshot = &later.snapshot;

    assert_eq!(snapshot.status, Status::Unavailable);
    assert_eq!(later.replay.requests().len(), 1);

    let message = &snapshot.error.as_ref().expect("error").message;
    assert!(
        message.chars().count() <= 200,
        "{}",
        message.chars().count()
    );
    assert!(
        !message.contains("</html>"),
        "the page is truncated: {message}"
    );
    assert!(
        message.chars().count()
            < std::fs::read_to_string(support::fixture("not-json", "usage.json"))
                .expect("fixture body")
                .chars()
                .count(),
        "only a snippet of the page is printed: {message}"
    );
}

// ADP-24
#[test]
fn adp_24_a_500_and_a_timeout_are_both_unavailable_but_distinguishable() {
    let earlier = run("ok-full");
    let server_error = run_later("http-500", &earlier);
    assert_eq!(server_error.snapshot.status, Status::Unavailable);
    assert_eq!(server_error.replay.requests().len(), 1);

    let replay = Replay::failing(HttpError::Timeout);
    let timeout = merged(
        &earlier.account,
        &earlier.snapshot,
        &replay,
        at("2026-11-13T01:00:00Z"),
    );
    assert_eq!(timeout.status, Status::Unavailable);

    let server_message = &server_error.snapshot.error.as_ref().expect("error").message;
    let timeout_message = &timeout.error.as_ref().expect("error").message;
    assert_ne!(server_message, timeout_message);
    assert!(server_message.contains("500"), "{server_message}");
    assert!(timeout_message.contains("timed out"), "{timeout_message}");
    for message in [server_message, timeout_message] {
        assert!(!message.contains("redacted-access-token"), "{message}");
    }
}

// ADP-25
#[test]
fn adp_25_identifiers_echoed_by_the_provider_are_placeholders() {
    let earlier = run("ok-full");
    let later = run_later("auth-401-token-expired", &earlier);
    let snapshot = &later.snapshot;
    let message = &snapshot.error.as_ref().expect("error").message;
    let json = serde_json::to_string(snapshot).expect("json");

    let body: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(support::fixture("auth-401-token-expired", "usage.json"))
            .expect("fixture body"),
    )
    .expect("fixture json");
    let detail = &body["error"];

    let secrets = [
        "user@example.com",
        detail["authorization"]
            .as_str()
            .expect("authorization")
            .trim_start_matches("Bearer "),
        detail["cookie"].as_str().expect("cookie"),
        detail["echoed"].as_str().expect("echoed"),
    ];
    for secret in secrets {
        assert!(!message.contains(secret), "{secret} leaked: {message}");
        assert!(!json.contains(secret), "{secret} leaked: {json}");
    }

    assert!(message.contains("[redacted-email]"), "{message}");
    assert!(message.contains("[redacted-token]"), "{message}");
}

#[test]
fn every_identifier_class_is_rewritten_in_a_provider_error() {
    let scenario = Scenario::load("ok-full");
    let account = scenario.account();
    let previous = Snapshot::unrefreshed(&account);
    let opaque = "Ab3".repeat(9);
    let jwt = synthetic_jwt(now().as_second() + 3_600);
    let email = "operator@example.com";
    let cookie = "session=a1b2c3d4e5f6";
    let key = format!("sk-live-{opaque}");
    let body = format!(
        r#"{{"error":{{"message":"Bearer {jwt} {email}","cookie":"{cookie}","api_key":"{key}"}}}}"#
    );
    let replay = Replay::new(vec![Ok(HttpResponse::new(401, body))]);

    let snapshot = merged(&account, &previous, &replay, now());
    let message = &snapshot.error.as_ref().expect("error").message;

    assert!(message.chars().count() <= 200, "{message}");
    for secret in [jwt.as_str(), email, cookie, key.as_str(), "a1b2c3d4e5f6"] {
        assert!(!message.contains(secret), "{secret} leaked: {message}");
    }
    for placeholder in [
        "[redacted-token]",
        "[redacted-email]",
        "[redacted-cookie]",
        "[redacted-key]",
    ] {
        assert!(
            message.contains(placeholder),
            "{placeholder} missing: {message}"
        );
    }
}

#[test]
fn a_malformed_success_body_is_unavailable() {
    let earlier = run("ok-full");
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, "<html>maintenance</html>"))]);

    let snapshot = merged(
        &earlier.account,
        &earlier.snapshot,
        &replay,
        at("2026-11-13T01:00:00Z"),
    );

    assert_eq!(snapshot.status, Status::Unavailable);
    assert_eq!(replay.requests().len(), 1);
    let message = &snapshot.error.as_ref().expect("error").message;
    assert!(!message.contains("maintenance"), "{message}");
}
