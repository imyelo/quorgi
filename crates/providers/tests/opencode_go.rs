//! Adapter behaviour against one recorded capture and synthetic fixture responses.
//!
//! `tests/fixtures/recorded/opencode-go-2026-11-14/` holds a real 200 from the
//! endpoint: `usage.{rolling,weekly,monthly}`, each `{status,percent,resetsAt}`, sent
//! with a bearer token. The synthetic directories cover shapes the capture does not
//! contain — a provider primary mark, a missing month, unreadable values, failures —
//! and each says so in its `meta.toml`.
//!
//! What these tests pin is the contract around the body — which keys become windows,
//! what a missing or unreadable value does, how a failure is classified, and which
//! header a request carries — not the numbers of a real account.
//!
//! A refresh is one request. The adapter is handed a credential core already resolved,
//! so most cases build one directly; the credential path itself is exercised through
//! `core::credential` where the source matters.

// The shared replay harness is written for the Codex cases; this file uses part of it.
#[allow(dead_code)]
mod support;

use std::fs;
use std::path::Path;

use jiff::Timestamp;
use quorgi_core::credential::{self, ResolvedCredential};
use quorgi_core::domain::{
    Account, AccountId, CredentialKind, CredentialRef, Failure, Observation, ProviderId, Status,
    Window, WindowKind,
};
use quorgi_providers::FetchContext;
use quorgi_providers::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
use quorgi_providers::opencode_go;

use support::{Replay, Scenario};

/// A token value long enough to be redacted as a known secret.
const TOKEN: &str = "redacted-access-token";

/// The one live capture: a real answer, not a design example.
const RECORDED: &str = "recorded/opencode-go-2026-11-14";

fn now() -> Timestamp {
    "2026-11-14T00:00:00Z".parse().expect("timestamp")
}

fn at(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

fn account() -> Account {
    Account {
        id: AccountId::new("opencode-go-work"),
        provider: ProviderId::new("opencode-go"),
        label: "opencode-go-work".to_string(),
        // The credential source is not this adapter's concern; the resolved token is.
        credential: CredentialRef {
            kind: CredentialKind::None,
            name: None,
        },
        options: toml_edit::Table::new(),
        enabled: true,
    }
}

fn with_base(base: &str) -> Account {
    let mut account = account();
    account
        .options
        .insert("base_url", toml_edit::value(base.to_string()));
    account
}

fn token() -> ResolvedCredential {
    ResolvedCredential {
        access_token: Some(TOKEN.to_string()),
        account_id: None,
        expires_at: None,
    }
}

fn fetch_with(
    account: &Account,
    credential: &ResolvedCredential,
    http: &dyn HttpClient,
) -> Result<Observation, Failure> {
    opencode_go::fetch(
        account,
        &FetchContext {
            http,
            now: now(),
            credential,
        },
    )
}

/// One refresh of the fixture account, plus the requests it actually made.
fn run(name: &str) -> (Result<Observation, Failure>, Vec<HttpRequest>) {
    let scenario = Scenario::load(name);
    let replay = scenario.replay();
    let outcome = fetch_with(&account(), &token(), &replay);
    (outcome, replay.requests())
}

fn observation(name: &str) -> Observation {
    run(name)
        .0
        .unwrap_or_else(|failure| panic!("{name} must normalise: {failure:?}"))
}

fn failure(name: &str) -> (Failure, Vec<HttpRequest>) {
    let (outcome, requests) = run(name);
    let failure = outcome.expect_err("the fixture is a failure");
    (failure, requests)
}

fn window<'a>(observation: &'a Observation, id: &str) -> &'a Window {
    observation
        .windows
        .iter()
        .find(|window| window.id == id)
        .unwrap_or_else(|| panic!("no window {id} in {:?}", ids(observation)))
}

fn ids(observation: &Observation) -> Vec<&str> {
    observation
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect()
}

// OGO-01
#[test]
fn the_three_windows_keep_their_provider_keys_and_percentages() {
    let observation = observation("opencode-three-windows");

    assert_eq!(ids(&observation), ["rolling", "weekly", "monthly"]);
    assert_eq!(observation.windows.len(), 3);

    let rolling = window(&observation, "rolling");
    assert_eq!(rolling.name, "rolling");
    assert_eq!(rolling.used_percent, Some(42.0));
    assert_eq!(rolling.remaining_percent, Some(58.0));
    assert_eq!(rolling.resets_at, Some(at("2026-11-14T05:00:00Z")));
    assert_eq!(rolling.kind, WindowKind::Recurring);
    assert_eq!(
        rolling.duration_secs, None,
        "the body states no duration, so none is invented"
    );

    let weekly = window(&observation, "weekly");
    assert_eq!(weekly.used_percent, Some(71.0));
    assert_eq!(weekly.remaining_percent, Some(29.0));

    let monthly = window(&observation, "monthly");
    assert_eq!(monthly.used_percent, Some(12.0));
    assert_eq!(monthly.remaining_percent, Some(88.0));
    assert_eq!(monthly.resets_at, Some(at("2026-12-01T00:00:00Z")));
}

// OGO-02
#[test]
fn the_request_carries_a_bearer_token_and_a_client_user_agent() {
    let (outcome, requests) = run("opencode-three-windows");
    assert!(outcome.is_ok(), "the canonical body must parse");

    assert_eq!(requests.len(), 1, "one refresh is one request");
    let request = &requests[0];
    assert_eq!(
        request.url, "https://opencode.ai/zen/go/v1/usage",
        "the default endpoint"
    );
    let expected = format!("Bearer {TOKEN}");
    assert_eq!(
        request.header_value("Authorization"),
        Some(expected.as_str()),
        "the token travels as a bearer credential: {:?}",
        request.headers
    );
    assert_eq!(
        request.header_value("x-opencode-session"),
        None,
        "the console-session header is the scheme the endpoint refuses"
    );
    assert!(
        request
            .header_value("User-Agent")
            .is_some_and(|agent| agent.starts_with("quorgi/")),
        "the settled client agent goes along: {:?}",
        request.headers
    );
}

// OGO-03
#[test]
fn a_configured_base_url_replaces_the_default_without_repeating_v1() {
    let scenario = Scenario::load("opencode-three-windows");
    let replay = scenario.replay();

    let observation = fetch_with(
        &with_base("https://gateway.example.com/opencode/v1/"),
        &token(),
        &replay,
    )
    .expect("the body is provider-shaped regardless of host");

    assert_eq!(observation.windows.len(), 3);
    assert_eq!(
        replay.requests()[0].url,
        "https://gateway.example.com/opencode/v1/usage"
    );
}

// OGO-04
#[test]
fn a_window_the_provider_marks_primary_is_primary_and_rolling_is_not_promoted() {
    let observation = observation("opencode-primary-marked");

    assert_eq!(
        observation
            .windows
            .iter()
            .filter(|window| window.primary)
            .count(),
        1,
        "exactly one window represents the account"
    );
    assert!(
        window(&observation, "weekly").primary,
        "the provider marked the weekly window"
    );
    assert!(
        !window(&observation, "rolling").primary,
        "a five-hour window is not primary by assumption"
    );
}

// OGO-05
#[test]
fn a_top_level_mark_names_the_primary_window() {
    let observation = observation("opencode-primary-named");

    assert!(window(&observation, "rolling").primary);
    assert!(!window(&observation, "weekly").primary);
    assert!(!window(&observation, "monthly").primary);
}

// OGO-06
#[test]
fn a_body_that_marks_no_window_reports_no_primary() {
    let observation = observation("opencode-three-windows");

    assert!(
        observation.windows.iter().all(|window| !window.primary),
        "quorgi does not choose a primary the provider did not: {:?}",
        ids(&observation)
    );
}

// OGO-07
#[test]
fn a_missing_month_window_leaves_the_other_two_intact() {
    let observation = observation("opencode-no-month");

    assert_eq!(ids(&observation), ["rolling", "weekly"]);
    assert_eq!(observation.windows.len(), 2);
    assert_eq!(
        window(&observation, "rolling").used_percent,
        Some(100.0),
        "an exhausted window is still a window"
    );
    assert_eq!(window(&observation, "rolling").remaining_percent, Some(0.0));
}

// OGO-08
#[test]
fn the_month_window_is_read_under_either_spelling_and_keeps_a_stated_duration() {
    let observation = observation("opencode-month-key");

    assert_eq!(ids(&observation), ["rolling", "billing-month"]);
    let month = window(&observation, "billing-month");
    assert_eq!(month.name, "Billing month");
    assert_eq!(month.duration_secs, Some(2_592_000));
    assert_eq!(month.used_percent, Some(12.0));
}

// OGO-09
#[test]
fn numeric_strings_are_numbers_and_unreadable_values_are_unknown() {
    let observation = observation("opencode-lenient");

    assert_eq!(
        observation.windows.len(),
        3,
        "no window is lost to one bad field"
    );
    assert_eq!(
        window(&observation, "rolling").used_percent,
        Some(42.5),
        "a percentage sent as a string is a percentage"
    );
    assert_eq!(
        window(&observation, "weekly").used_percent,
        Some(100.0),
        "an out-of-range percentage is clamped"
    );
    assert_eq!(window(&observation, "weekly").remaining_percent, Some(0.0));

    let monthly = window(&observation, "monthly");
    assert_eq!(
        monthly.used_percent, None,
        "an unreadable percentage is unknown, never zero"
    );
    assert_eq!(monthly.remaining_percent, None);
    assert_eq!(
        monthly.resets_at, None,
        "a numeric reset time is ambiguous in unit and stays unknown"
    );
}

// OGO-10
#[test]
fn a_null_window_entry_is_skipped_by_itself() {
    let observation = observation("opencode-null-window");

    assert_eq!(ids(&observation), ["rolling", "monthly"]);
    assert_eq!(observation.windows.len(), 2);
}

// OGO-11
#[test]
fn fields_outside_the_contract_do_not_become_windows_or_values() {
    let observation = observation("opencode-three-windows");

    assert_eq!(
        observation.windows.len(),
        3,
        "the extra daily window is not part of the documented contract"
    );
    assert!(observation.plan.is_none(), "no plan name is invented");
    assert!(observation.balances.is_empty());
    assert!(observation.reset_cards.is_none());
    assert!(observation.source_time.is_none());
}

// OGO-12
#[test]
fn a_percentage_is_not_multiplied_into_a_count() {
    let observation = observation("opencode-three-windows");
    let rolling = window(&observation, "rolling");

    assert_eq!(rolling.used, None);
    assert_eq!(rolling.limit, None);
    assert_eq!(
        rolling.remaining, None,
        "a quota the provider never stated is not derived from a percentage"
    );
}

// OGO-13
#[test]
fn a_401_is_unauthenticated_and_the_token_stays_out_of_the_message() {
    let (failure, requests) = failure("opencode-401");

    assert_eq!(failure.status, Status::Unauthenticated);
    assert_eq!(requests.len(), 1);
    assert!(failure.message.contains("HTTP 401"), "{}", failure.message);
    assert!(
        failure.message.contains("access token"),
        "the message names what was refused: {}",
        failure.message
    );
    assert!(!failure.message.contains(TOKEN), "{}", failure.message);
}

// OGO-14
#[test]
fn a_403_is_unavailable_not_a_bad_credential() {
    // Other clients read 403 as a lapsed subscription. The project-wide mapping puts
    // every status other than 401 and 429 in `unavailable`, and one provider does not
    // get to reinterpret it.
    let (failure, requests) = failure("opencode-403");

    assert_eq!(failure.status, Status::Unavailable);
    assert_eq!(requests.len(), 1);
    assert!(failure.message.contains("HTTP 403"), "{}", failure.message);
    assert!(
        !failure.message.contains(TOKEN),
        "a provider echo is redacted: {}",
        failure.message
    );
}

// OGO-15
#[test]
fn a_429_is_rate_limited_and_retry_after_is_not_data() {
    let (failure, requests) = failure("opencode-429");

    assert_eq!(failure.status, Status::RateLimited);
    assert_eq!(requests.len(), 1);

    let message = &failure.message;
    assert!(!message.contains("120"), "{message}");
    assert!(
        !message.to_ascii_lowercase().contains("retry-after"),
        "{message}"
    );
}

// OGO-16
#[test]
fn a_5xx_is_unavailable_with_a_short_snippet() {
    let (failure, requests) = failure("opencode-500");

    assert_eq!(failure.status, Status::Unavailable);
    assert_eq!(requests.len(), 1);
    assert!(failure.message.contains("HTTP 500"), "{}", failure.message);
    assert!(
        failure.message.contains("internal error"),
        "the provider's own words help: {}",
        failure.message
    );
    assert!(
        failure.message.chars().count() <= 200,
        "{}",
        failure.message.chars().count()
    );
}

// OGO-17
#[test]
fn a_malformed_success_body_is_unavailable() {
    let (failure, requests) = failure("opencode-bad-json");

    assert_eq!(failure.status, Status::Unavailable);
    assert_eq!(requests.len(), 1);
    assert!(
        failure.message.contains("malformed JSON"),
        "{}",
        failure.message
    );
    assert!(
        !failure.message.contains("maintenance"),
        "the page is not quoted into the message: {}",
        failure.message
    );
}

// OGO-18
#[test]
fn a_timeout_is_unavailable_and_does_not_leak_the_token() {
    let replay = Replay::failing(HttpError::Timeout);

    let failure = fetch_with(&account(), &token(), &replay).expect_err("a timeout is an error");

    assert_eq!(failure.status, Status::Unavailable);
    assert_eq!(failure.message, "request timed out");
    assert_eq!(replay.requests().len(), 1);
}

// OGO-19
#[test]
fn a_credential_without_a_token_is_misconfigured_and_sends_nothing() {
    let scenario = Scenario::load("opencode-three-windows");
    let replay = scenario.replay();
    let resolved = credential::resolve(
        &CredentialRef {
            kind: CredentialKind::None,
            name: None,
        },
        Path::new("/nonexistent/quorgi-test-secrets.toml"),
        now(),
    )
    .expect("a credential that declares no secret still resolves");

    let failure =
        fetch_with(&account(), &resolved, &replay).expect_err("an access token is required here");

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(
        failure.message.contains("access token"),
        "the message names what is missing: {}",
        failure.message
    );
    assert!(
        !failure.message.contains("x-opencode-session"),
        "the header the endpoint refuses is not asked for: {}",
        failure.message
    );
    assert!(
        replay.requests().is_empty(),
        "a request without a token is never sent"
    );
}

// OGO-20
#[test]
fn the_token_comes_from_whichever_credential_core_resolved() {
    let directory = tempfile::TempDir::new().expect("temp dir");
    let secrets = directory.path().join("secrets.toml");
    std::fs::write(&secrets, format!("opencode-go = \"{TOKEN}\"\n")).expect("write secrets");

    let resolved = credential::resolve(
        &CredentialRef {
            kind: CredentialKind::Secret,
            name: Some("opencode-go".to_string()),
        },
        &secrets,
        now(),
    )
    .expect("the secret resolves");

    let scenario = Scenario::load("opencode-three-windows");
    let replay = scenario.replay();
    let observation =
        fetch_with(&account(), &resolved, &replay).expect("the body still normalises");

    assert_eq!(observation.windows.len(), 3);
    let expected = format!("Bearer {TOKEN}");
    assert_eq!(
        replay.requests()[0].header_value("Authorization"),
        Some(expected.as_str())
    );
}

// OGO-21
#[test]
fn an_error_body_is_redacted_and_truncated() {
    let replay = Replay::new(vec![Ok(HttpResponse::new(
        401,
        format!(
            "{{\"error\":\"session {TOKEN} rejected for user@example.com {}\"}}",
            "x".repeat(2_000)
        ),
    ))]);

    let failure = fetch_with(&account(), &token(), &replay).expect_err("a 401 is an error");
    let message = &failure.message;

    assert_eq!(failure.status, Status::Unauthenticated);
    assert!(
        message.chars().count() <= 200,
        "{}",
        message.chars().count()
    );
    assert!(!message.contains(TOKEN), "{message}");
    assert!(!message.contains("user@example.com"), "{message}");
    assert!(message.contains("[redacted-email]"), "{message}");
}

// OGO-22
#[test]
fn an_empty_object_is_a_successful_empty_answer() {
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, "{}"))]);

    let observation =
        fetch_with(&account(), &token(), &replay).expect("an empty body is not a parse failure");

    assert!(observation.windows.is_empty());
    assert!(observation.plan.is_none());
    assert_eq!(replay.requests().len(), 1);
}

// OGO-23
#[test]
fn the_recorded_capture_is_three_windows_of_used_percentages() {
    let observation = observation(RECORDED);

    assert_eq!(ids(&observation), ["rolling", "weekly", "monthly"]);
    assert_eq!(
        observation.windows.len(),
        3,
        "the capture reports all three windows"
    );

    for window in &observation.windows {
        let used = window
            .used_percent
            .unwrap_or_else(|| panic!("{}: percent is read", window.id));
        assert!(
            (0.0..=100.0).contains(&used),
            "{}: a used percentage stays in range: {used}",
            window.id
        );
        assert_eq!(
            window.remaining_percent,
            Some(100.0 - used),
            "{}: remaining is the other side of 100",
            window.id
        );
        assert!(
            window.resets_at.is_some(),
            "{}: resetsAt parses as a timestamp",
            window.id
        );
        assert_eq!(
            window.duration_secs, None,
            "{}: the body states no duration",
            window.id
        );
        assert_eq!(window.kind, WindowKind::Recurring);
        assert!(
            !window.primary,
            "{}: the capture marks no window primary, so none is promoted",
            window.id
        );
    }

    assert!(observation.plan.is_none(), "the body names no plan");
    assert!(observation.balances.is_empty());
    assert!(observation.reset_cards.is_none());
    assert!(observation.source_time.is_none());
}

// OGO-24
#[test]
fn a_401_with_a_usage_shaped_body_is_still_unauthenticated() {
    // The status decides, not the body: a refused credential is unauthenticated even
    // when the provider echoes something that looks like a successful answer.
    let body = fs::read(support::fixture(RECORDED, "usage.json")).expect("the captured body");
    let replay = Replay::new(vec![Ok(HttpResponse::new(401, body))]);

    let failure = fetch_with(&account(), &token(), &replay).expect_err("a 401 is an error");

    assert_eq!(failure.status, Status::Unauthenticated);
    assert!(failure.message.contains("HTTP 401"), "{}", failure.message);
    assert!(!failure.message.contains(TOKEN), "{}", failure.message);
    assert_eq!(replay.requests().len(), 1);
}

// OGO-25
#[test]
fn the_recorded_fixture_says_it_is_a_real_capture_and_carries_no_identifier() {
    let meta = fs::read_to_string(support::fixture(RECORDED, "meta.toml")).expect("meta");

    assert!(meta.contains("synthetic = false"), "{meta}");
    assert!(meta.contains("recorded = true"), "{meta}");
    assert!(meta.contains("recorded_on = \"2026-11-14\""), "{meta}");
    assert!(meta.contains("http_status = 200"), "{meta}");
    assert!(
        meta.contains("Authorization: Bearer"),
        "the header used is recorded: {meta}"
    );

    let body = fs::read_to_string(support::fixture(RECORDED, "usage.json")).expect("body");
    assert!(!body.contains('@'), "an email survived: {body}");
    assert!(
        !body.contains("Bearer") && !body.contains("x-opencode-session"),
        "the body carries no credential: {body}"
    );
}
