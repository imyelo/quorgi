//! The DeepSeek adapter, exercised through the same refresh path the CLI uses.
//!
//! `tests/fixtures/recorded/deepseek-2026-11-16/` holds the two real 401 bodies this
//! machine captured on 2026-11-16; every other body here is written in the case. The
//! success shape is one of those written bodies: no DeepSeek key exists on this
//! machine, so the 200 body comes from the provider's documentation and lives beside
//! the assertions rather than in a directory that says `synthetic = false`.
//!
//! Each case composes a refresh the way the CLI does: the credential is already
//! resolved, the adapter fetches and normalises, and the coordinator's merge is
//! reproduced with [`Snapshot::observed`] / [`Snapshot::failed`], so the assertions
//! read the stored answer rather than a half-built one.

// The shared replay harness serves every adapter's cases; this file uses part of it.
#[allow(dead_code)]
mod support;

use std::fs;

use jiff::Timestamp;
use quorgi_core::credential::ResolvedCredential;
use quorgi_core::domain::{
    Account, AccountId, Balance, CredentialKind, CredentialRef, Failure, Observation, ProviderId,
    Snapshot, Status, Unit,
};
use quorgi_core::redact::TOKEN_PLACEHOLDER;
use quorgi_providers::FetchContext;
use quorgi_providers::deepseek;
use quorgi_providers::http::{HttpClient, HttpError, HttpResponse};
use support::Replay;

const RECORDED: &str = "recorded/deepseek-2026-11-16";

/// A key this test invented. The capture carries only the service's mask, so the
/// redaction case puts this where a message would quote what was sent.
const KEY: &str = "sk-deepseek-test-0000000000000000";

/// Synthetic: the documented success shape for one currency. No DeepSeek key exists on
/// this machine, so the 200 body is written here instead of in a directory that says
/// `synthetic = false`.
const ONE_CURRENCY: &str = r#"{"is_available":true,"balance_infos":[
    {"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"}
]}"#;

/// Synthetic, as above: the same answer with the account's second currency.
const TWO_CURRENCIES: &str = r#"{"is_available":true,"balance_infos":[
    {"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"},
    {"currency":"USD","total_balance":"9.99","granted_balance":"0.00","topped_up_balance":"9.99"}
]}"#;

fn now() -> Timestamp {
    "2026-11-16T00:00:00Z".parse().expect("timestamp")
}

fn recorded(file: &str) -> Vec<u8> {
    fs::read(support::fixture(RECORDED, file)).expect("the recorded body")
}

/// A DeepSeek account, optionally naming its own host.
fn account(base: Option<&str>) -> Account {
    let mut account = Account {
        id: AccountId::new("deepseek-personal"),
        provider: ProviderId::new("deepseek"),
        label: "deepseek-personal".to_string(),
        credential: CredentialRef {
            kind: CredentialKind::Secret,
            name: Some("deepseek".to_string()),
        },
        options: toml_edit::Table::new(),
        enabled: true,
    };

    if let Some(base) = base {
        account
            .options
            .insert("base_url", toml_edit::value(base.to_string()));
    }

    account
}

fn with_key() -> ResolvedCredential {
    ResolvedCredential {
        access_token: Some(KEY.to_string()),
        account_id: None,
        expires_at: None,
    }
}

fn without_key() -> ResolvedCredential {
    ResolvedCredential {
        access_token: None,
        account_id: None,
        expires_at: None,
    }
}

fn attempt(
    account: &Account,
    http: &dyn HttpClient,
    credential: &ResolvedCredential,
) -> Result<Observation, Failure> {
    deepseek::fetch(
        account,
        &FetchContext {
            http,
            now: now(),
            credential,
        },
    )
}

/// The snapshot the coordinator would store for one attempt with a key.
fn merged(account: &Account, http: &dyn HttpClient) -> Snapshot {
    let previous = Snapshot::unrefreshed(account);
    match attempt(account, http, &with_key()) {
        Ok(observation) => Snapshot::observed(account, now(), observation),
        Err(failure) => Snapshot::failed(&previous, failure),
    }
}

/// One refresh whose single answer is this status and body.
fn run(status: u16, body: impl Into<Vec<u8>>) -> (Snapshot, Replay) {
    let replay = Replay::new(vec![Ok(HttpResponse::new(status, body))]);
    let snapshot = merged(&account(None), &replay);
    (snapshot, replay)
}

fn error_message(snapshot: &Snapshot) -> &str {
    &snapshot.error.as_ref().expect("an error").message
}

fn money(value: f64, currency: &str) -> Balance {
    Balance {
        value,
        unit: Unit::Usd {
            currency: currency.to_string(),
        },
    }
}

// DS-01
#[test]
fn the_recorded_refusal_does_not_echo_the_key() {
    // The provider masks a key in its own message, but a body is not trusted to: the
    // test puts the key where a message would quote it.
    let body = String::from_utf8(recorded("unauthorized-with-key.json"))
        .expect("the recorded body is UTF-8")
        .replace("****alid", KEY);
    let (snapshot, replay) = run(401, body);
    let message = error_message(&snapshot);

    assert_eq!(snapshot.status, Status::Unauthenticated);
    assert!(message.contains("HTTP 401"), "{message}");
    assert!(message.contains("Authentication Fails"), "{message}");
    assert!(!message.contains(KEY), "the key survived: {message}");
    assert!(
        message.contains(TOKEN_PLACEHOLDER),
        "the key is replaced, not dropped: {message}"
    );
    assert_eq!(replay.requests().len(), 1);
}

// DS-02
#[test]
fn the_governor_refusal_quotes_the_providers_own_sentence() {
    // The real no-credential answer: HTTP 401 with error.type=authentication_error.
    let (snapshot, replay) = run(401, recorded("unauthorized.json"));
    let message = error_message(&snapshot);

    assert_eq!(snapshot.status, Status::Unauthenticated);
    assert!(
        message.contains("provider rejected the API key (HTTP 401)"),
        "{message}"
    );
    assert!(
        message.contains("Authentication Fails (governor)"),
        "the provider's sentence is quoted: {message}"
    );
    assert!(
        message.contains("request_id: 7c2561cd-21b4-462d-ab85-4f7b4a263cfd"),
        "{message}"
    );
    assert_eq!(replay.requests().len(), 1);
}

#[test]
fn a_body_that_names_an_authentication_failure_is_unauthenticated_whatever_its_status() {
    for status in [400, 403, 500] {
        let body = r#"{"error":{"message":"login required","type":"authentication_error","param":null,"code":"invalid_request_error"}}"#;
        let (snapshot, _) = run(status, body);

        assert_eq!(
            snapshot.status,
            Status::Unauthenticated,
            "HTTP {status} with error.type=authentication_error"
        );
    }
}

#[test]
fn a_forbidden_answer_is_unavailable_because_this_provider_does_not_group_it() {
    let (snapshot, _) = run(403, "forbidden");
    let message = error_message(&snapshot);

    assert_eq!(snapshot.status, Status::Unavailable);
    assert!(message.contains("HTTP 403"), "{message}");
}

#[test]
fn a_rate_limit_and_a_server_error_are_told_apart() {
    for (status, expected) in [(429, Status::RateLimited), (500, Status::Unavailable)] {
        let (snapshot, _) = run(status, "");
        let message = error_message(&snapshot);

        assert_eq!(snapshot.status, expected, "HTTP {status}");
        assert!(message.contains(&format!("HTTP {status}")), "{message}");
    }
}

#[test]
fn a_timeout_is_unavailable_and_says_so() {
    let replay = Replay::failing(HttpError::Timeout);
    let snapshot = merged(&account(None), &replay);

    assert_eq!(snapshot.status, Status::Unavailable);
    assert_eq!(error_message(&snapshot), "request timed out");
    assert_eq!(replay.requests().len(), 1);
}

#[test]
fn a_body_that_is_not_json_is_unavailable_and_quotes_nothing() {
    for body in ["<html>maintenance</html>", "", "{\"is_available\":true,"] {
        let (snapshot, _) = run(200, body);
        let message = error_message(&snapshot);

        assert_eq!(snapshot.status, Status::Unavailable, "{body:?}");
        assert!(message.contains("malformed JSON"), "{body:?}: {message}");
        assert!(!message.contains("maintenance"), "{body:?}: {message}");
    }
}

#[test]
fn one_currency_is_one_balance_and_the_request_is_one_signed_get() {
    let (snapshot, replay) = run(200, ONE_CURRENCY);

    assert_eq!(snapshot.status, Status::Ok, "{:?}", snapshot.error);
    assert_eq!(snapshot.balances, vec![money(110.0, "CNY")]);
    assert!(snapshot.windows.is_empty());

    let requests = replay.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.url, "https://api.deepseek.com/user/balance");
    let bearer = format!("Bearer {KEY}");
    assert_eq!(request.header_value("Authorization"), Some(bearer.as_str()));
    assert_eq!(request.header_value("Accept"), Some("application/json"));
}

#[test]
fn two_currencies_are_two_balances_in_the_bodys_order() {
    let (snapshot, _) = run(200, TWO_CURRENCIES);

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(
        snapshot.balances,
        vec![money(110.0, "CNY"), money(9.99, "USD")],
        "nothing is reordered and the two parts are not merged"
    );
}

#[test]
fn a_total_sent_as_a_json_number_is_the_same_amount() {
    let body = r#"{"is_available":true,"balance_infos":[
        {"currency":"USD","total_balance":9.99,"granted_balance":0,"topped_up_balance":9.99}
    ]}"#;

    let (snapshot, _) = run(200, body);

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(snapshot.balances, vec![money(9.99, "USD")]);
}

#[test]
fn an_unreadable_entry_costs_only_itself_and_an_unknown_currency_is_kept() {
    let body = r#"{"is_available":true,"balance_infos":[
        {"currency":"CNY","total_balance":"110.00"},
        {"currency":"CNY","total_balance":"n/a"},
        {"total_balance":"5.00"},
        {"currency":"","total_balance":"6.00"},
        {"currency":"EUR","total_balance":"7.00"},
        {"currency":"cny","total_balance":"8.00"}
    ]}"#;

    let (snapshot, _) = run(200, body);

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(
        snapshot.balances,
        vec![money(110.0, "CNY"), money(7.0, "EUR"), money(8.0, "CNY")],
        "an unreadable or unnamed entry is dropped, EUR is kept, and cny is CNY"
    );
}

#[test]
fn an_empty_balance_list_is_an_answer_and_a_missing_one_is_not() {
    let (empty, _) = run(200, r#"{"is_available":true,"balance_infos":[]}"#);
    assert_eq!(empty.status, Status::Ok);
    assert!(empty.balances.is_empty(), "nothing is invented");
    assert!(empty.windows.is_empty());

    for body in [
        r#"{"is_available":true}"#,
        r#"{"is_available":true,"balance_infos":null}"#,
    ] {
        let (snapshot, _) = run(200, body);
        let message = error_message(&snapshot);

        assert_eq!(snapshot.status, Status::Unavailable, "{body}");
        assert!(
            message.contains("without a balance list"),
            "{body}: {message}"
        );
    }
}

#[test]
fn an_unavailable_balance_is_still_a_refresh_that_reports_its_amount() {
    let body = r#"{"is_available":false,"balance_infos":[
        {"currency":"CNY","total_balance":"0.00","granted_balance":"0.00","topped_up_balance":"0.00"}
    ]}"#;

    let (snapshot, _) = run(200, body);

    assert_eq!(
        snapshot.status,
        Status::Ok,
        "the amount is a fact about the account; the flag is a verdict about spending"
    );
    assert_eq!(
        snapshot.balances,
        vec![money(0.0, "CNY")],
        "a readable zero is a value"
    );
    assert!(snapshot.error.is_none());
}

#[test]
fn a_base_url_override_moves_the_endpoint_and_adds_the_path_once() {
    for (base, expected) in [
        (
            "https://relay.example.com",
            "https://relay.example.com/user/balance",
        ),
        (
            "https://relay.example.com/",
            "https://relay.example.com/user/balance",
        ),
        (
            "https://relay.example.com/user/balance",
            "https://relay.example.com/user/balance",
        ),
        (
            "https://relay.example.com/user/balance/",
            "https://relay.example.com/user/balance",
        ),
    ] {
        let replay = Replay::new(vec![Ok(HttpResponse::new(200, ONE_CURRENCY))]);
        let snapshot = merged(&account(Some(base)), &replay);

        assert_eq!(snapshot.status, Status::Ok, "{base}");
        let requests = replay.requests();
        assert_eq!(requests.len(), 1, "{base}");
        assert_eq!(requests[0].url, expected, "{base}");
    }
}

#[test]
fn an_account_with_no_credential_is_misconfigured_and_asks_nothing() {
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, ONE_CURRENCY))]);

    let failure = attempt(&account(None), &replay, &without_key()).expect_err("no credential");

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(
        failure.message.contains("needs a credential"),
        "{failure:?}"
    );
    assert!(
        replay.requests().is_empty(),
        "a missing credential is answered before anything is sent"
    );
}

#[test]
fn the_coordinator_merges_a_later_failure_over_the_balance_it_kept() {
    let account = account(None);
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, TWO_CURRENCIES))]);
    let observation = attempt(&account, &replay, &with_key()).expect("an answer");
    let observed = Snapshot::observed(&account, now(), observation);

    assert_eq!(observed.status, Status::Ok);
    assert_eq!(
        observed.balances,
        vec![money(110.0, "CNY"), money(9.99, "USD")]
    );
    assert!(observed.windows.is_empty());
    assert_eq!(observed.plan, None);

    let later = Replay::new(vec![Ok(HttpResponse::new(500, ""))]);
    let failure = attempt(&account, &later, &with_key()).expect_err("a later failure");
    let failed = Snapshot::failed(&observed, failure);

    assert_eq!(failed.status, Status::Unavailable);
    assert_eq!(
        failed.balances, observed.balances,
        "a failure erases no number"
    );
    assert_eq!(
        failed.observed_at, observed.observed_at,
        "and it does not reset the clock"
    );
    assert!(failed.error.is_some());
}

#[test]
fn the_registered_limits_are_the_adapter_defaults() {
    let defaults = quorgi_providers::limits(deepseek::ID, None).expect("registered");

    assert_eq!(defaults.min_interval_secs, 300);
    assert_eq!(defaults.ttl_secs, 1_800);
}
