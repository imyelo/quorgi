//! The MiniMax adapter, as a caller can observe it.
//!
//! Every fixture under `tests/fixtures/minimax-*` is synthetic: the shape is
//! inferred from public documentation rather than captured from the live service,
//! because the live smoke is still waiting for authorisation. Each scenario says so
//! in its `meta.toml`, and a test checks that the marker is still there.
//!
//! The fallback is the part worth pinning: it must happen only after the first host
//! failed, only once, and against a different host. A replay client answers in the
//! order the adapter asks, so a request count plus the recorded hosts prove all
//! three.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;

use jiff::Timestamp;
use quorgi_core::credential::ResolvedCredential;
use quorgi_core::domain::{
    Account, AccountId, CredentialKind, CredentialRef, Failure, Observation, ProviderId, Status,
    Unit, Window,
};
use quorgi_providers::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
use quorgi_providers::{FetchContext, fetch};
use toml_edit::Table;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const API_KEY: &str = "synthetic-minimax-key";
const NO_WINDOW_LIST: &str = r#"{"data":{"plan":"Coding Plan"}}"#;
const ALL_NOT_APPLICABLE: &str =
    r#"{"data":{"windows":[{"window":"interval","status":3},{"window":"weekly","status":3}]}}"#;

fn now() -> Timestamp {
    "2026-11-14T00:00:00Z".parse().expect("timestamp")
}

fn epoch(seconds: i64) -> Timestamp {
    Timestamp::from_second(seconds).expect("timestamp")
}

// ---------------------------------------------------------------- fixtures

/// One scenario: the responses its attempts are answered with, in order.
struct Scenario {
    attempts: Vec<(u16, Vec<u8>)>,
    synthetic: bool,
    shape: String,
}

impl Scenario {
    fn load(name: &str) -> Self {
        let directory = Path::new(FIXTURES).join(name);
        let meta = std::fs::read_to_string(directory.join("meta.toml"))
            .unwrap_or_else(|error| panic!("reading {name}/meta.toml: {error}"));

        let mut attempts: Vec<(u16, Vec<u8>)> = Vec::new();
        let mut synthetic = false;
        let mut shape = String::new();

        for line in meta.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line == "[[attempt]]" {
                attempts.push((200, Vec::new()));
                continue;
            }

            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches('"');

            match key.trim() {
                "synthetic" => synthetic = value == "true",
                "shape" => shape = value.to_string(),
                "status" => {
                    let status = value
                        .parse()
                        .unwrap_or_else(|_| panic!("{name}: unreadable status {value}"));
                    attempts
                        .last_mut()
                        .unwrap_or_else(|| panic!("{name}: status outside an attempt"))
                        .0 = status;
                }
                "body" => {
                    let body = std::fs::read(directory.join(value))
                        .unwrap_or_else(|error| panic!("reading {name}/{value}: {error}"));
                    attempts
                        .last_mut()
                        .unwrap_or_else(|| panic!("{name}: body outside an attempt"))
                        .1 = body;
                }
                _ => {}
            }
        }

        Self {
            attempts,
            synthetic,
            shape,
        }
    }

    fn replay(&self) -> Replay {
        Replay::new(
            self.attempts
                .iter()
                .map(|(status, body)| Ok(HttpResponse::new(*status, body.clone())))
                .collect(),
        )
    }
}

// ---------------------------------------------------------------- replay

/// A client that answers from a queue and remembers what it was asked.
struct Replay {
    responses: Mutex<VecDeque<Result<HttpResponse, HttpError>>>,
    requests: Mutex<Vec<HttpRequest>>,
}

impl Replay {
    fn new(responses: Vec<Result<HttpResponse, HttpError>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

impl HttpClient for Replay {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.clone());

        self.responses
            .lock()
            .expect("responses lock")
            .pop_front()
            .unwrap_or_else(|| Err(HttpError::Transport("no response queued".to_string())))
    }
}

fn response(status: u16, body: &str) -> Result<HttpResponse, HttpError> {
    Ok(HttpResponse::new(status, body))
}

// ---------------------------------------------------------------- the account

fn account() -> Account {
    Account {
        id: AccountId::new("minimax-work"),
        provider: ProviderId::new("minimax"),
        label: "minimax-work".to_string(),
        credential: CredentialRef {
            kind: CredentialKind::Env,
            name: Some("MINIMAX_API_KEY".to_string()),
        },
        options: Table::new(),
        enabled: true,
    }
}

fn account_on(base: &str) -> Account {
    let mut account = account();
    account
        .options
        .insert("base_url", toml_edit::value(base.to_string()));
    account
}

fn with_key(key: Option<&str>) -> ResolvedCredential {
    ResolvedCredential {
        access_token: key.map(str::to_string),
        account_id: None,
    }
}

fn refresh_with(
    account: &Account,
    credential: &ResolvedCredential,
    http: &dyn HttpClient,
) -> Result<Observation, Failure> {
    let context = FetchContext {
        http,
        now: now(),
        credential,
    };
    fetch(account, &context)
}

fn refresh(account: &Account, http: &dyn HttpClient) -> Result<Observation, Failure> {
    let credential = with_key(Some(API_KEY));
    refresh_with(account, &credential, http)
}

/// The host of a request URL, which is what the fallback is about.
fn host(request: &HttpRequest) -> String {
    let after_scheme = request
        .url
        .split_once("://")
        .map_or(request.url.as_str(), |(_, rest)| rest);
    after_scheme
        .split('/')
        .next()
        .unwrap_or(after_scheme)
        .to_string()
}

fn window<'a>(observation: &'a Observation, id: &str) -> &'a Window {
    observation
        .windows
        .iter()
        .find(|window| window.id == id)
        .unwrap_or_else(|| {
            panic!(
                "no window {id}; got {:?}",
                observation
                    .windows
                    .iter()
                    .map(|window| window.id.as_str())
                    .collect::<Vec<_>>()
            )
        })
}

// ---------------------------------------------------------------- a healthy plan

#[test]
fn a_healthy_plan_reports_its_interval_and_weekly_windows() {
    let scenario = Scenario::load("minimax-ok");
    let replay = scenario.replay();

    let observation = refresh(&account(), &replay).expect("a healthy body is an answer");

    assert_eq!(observation.plan.as_deref(), Some("Coding Plan"));

    let ids: Vec<&str> = observation
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(ids, vec!["interval", "weekly"], "provider keys are the ids");
    assert_eq!(
        replay.requests().len(),
        1,
        "the international host answered"
    );
}

#[test]
fn the_interval_window_is_the_primary_one() {
    let scenario = Scenario::load("minimax-ok");
    let observation = refresh(&account(), &scenario.replay()).expect("healthy body");

    assert!(window(&observation, "interval").primary);
    assert!(!window(&observation, "weekly").primary);
}

#[test]
fn each_window_keeps_the_providers_name_and_length() {
    let scenario = Scenario::load("minimax-ok");
    let observation = refresh(&account(), &scenario.replay()).expect("healthy body");

    let interval = window(&observation, "interval");
    assert_eq!(interval.name, "5-hour");
    assert_eq!(interval.duration_secs, Some(5 * 3_600));
    assert_eq!(interval.resets_at, Some(epoch(1_763_000_000)));

    let weekly = window(&observation, "weekly");
    assert_eq!(weekly.name, "Weekly");
    assert_eq!(weekly.duration_secs, Some(7 * 86_400));
    assert_eq!(weekly.resets_at, Some(epoch(1_763_500_000)));
}

#[test]
fn percentages_cover_both_sides_of_the_same_window() {
    let scenario = Scenario::load("minimax-ok");
    let observation = refresh(&account(), &scenario.replay()).expect("healthy body");

    let interval = window(&observation, "interval");
    assert_eq!(interval.used_percent, Some(12.0));
    assert_eq!(interval.remaining_percent, Some(88.0));

    let weekly = window(&observation, "weekly");
    assert_eq!(weekly.used_percent, Some(15.0));
    assert_eq!(weekly.remaining_percent, Some(85.0));
}

#[test]
fn the_counts_the_provider_sent_are_kept_without_inventing_a_unit_or_a_remainder() {
    let scenario = Scenario::load("minimax-ok");
    let observation = refresh(&account(), &scenario.replay()).expect("healthy body");

    let interval = window(&observation, "interval");
    assert_eq!(
        interval.used.as_ref().map(|used| used.value),
        Some(120.0),
        "the used count is the provider's"
    );
    assert_eq!(
        interval.used.as_ref().map(|used| &used.unit),
        Some(&Unit::Unknown),
        "the provider did not say what the count counts"
    );
    assert_eq!(
        interval.limit.as_ref().map(|limit| limit.value),
        Some(1000.0)
    );
    assert!(
        interval.remaining.is_none(),
        "a remaining count that was not sent is not a subtraction we perform"
    );
}

#[test]
fn the_request_is_a_bearer_get_to_the_token_plan_path() {
    let scenario = Scenario::load("minimax-ok");
    let replay = scenario.replay();

    refresh(&account(), &replay).expect("healthy body");

    let requests = replay.requests();
    let request = &requests[0];
    assert_eq!(request.url, "https://api.minimax.io/v1/token_plan/remains");
    assert_eq!(
        request.header_value("Authorization"),
        Some("Bearer synthetic-minimax-key")
    );
}

// ---------------------------------------------------------------- not applicable

#[test]
fn a_window_the_provider_calls_not_applicable_is_absent_rather_than_zero() {
    let scenario = Scenario::load("minimax-status-3");
    let replay = scenario.replay();

    let observation = refresh(&account(), &replay).expect("status 3 is not an error");

    assert_eq!(observation.windows.len(), 1, "the interval window is gone");
    assert_eq!(observation.windows[0].id, "weekly");
    assert!(
        window(&observation, "weekly").used_percent.is_some(),
        "the window that does apply is untouched"
    );
    assert_eq!(
        replay.requests().len(),
        1,
        "status 3 must not trigger the fallback"
    );
}

#[test]
fn a_plan_that_reports_nothing_applicable_is_still_a_success() {
    let replay = Replay::new(vec![response(200, ALL_NOT_APPLICABLE)]);

    let observation = refresh(&account(), &replay).expect("an empty answer is an answer");

    assert!(observation.windows.is_empty());
    assert_eq!(replay.requests().len(), 1, "an empty plan is not a failure");
}

#[test]
fn an_absent_status_is_not_the_same_as_not_applicable() {
    let body = r#"{"data":{"windows":[{"window":"interval","used":10,"limit":40}]}}"#;
    let replay = Replay::new(vec![response(200, body)]);

    let observation = refresh(&account(), &replay).expect("a window without a status counts");

    assert_eq!(observation.windows.len(), 1);
    assert_eq!(window(&observation, "interval").used_percent, Some(25.0));
}

// ---------------------------------------------------------------- the fallback

#[test]
fn a_failing_international_host_falls_back_to_the_domestic_one() {
    let scenario = Scenario::load("minimax-fallback");
    let replay = scenario.replay();

    let observation = refresh(&account(), &replay).expect("the second host answers");

    // The plan name comes from the domestic body, so this answer can only have been
    // produced after the first attempt failed.
    assert_eq!(observation.plan.as_deref(), Some("Domestic Coding Plan"));
    assert_eq!(observation.windows.len(), 2);
}

#[test]
fn the_fallback_asks_a_different_host_exactly_once() {
    let scenario = Scenario::load("minimax-fallback");
    let replay = scenario.replay();

    refresh(&account(), &replay).expect("the second host answers");

    let requests = replay.requests();
    assert_eq!(requests.len(), 2, "one attempt per host, and then done");
    assert_eq!(host(&requests[0]), "api.minimax.io");
    assert_eq!(host(&requests[1]), "api.minimaxi.com");
    assert_ne!(
        host(&requests[0]),
        host(&requests[1]),
        "a fallback that retries the same host is not a fallback"
    );
}

#[test]
fn both_attempts_carry_the_same_key() {
    let scenario = Scenario::load("minimax-fallback");
    let replay = scenario.replay();

    refresh(&account(), &replay).expect("the second host answers");

    for request in replay.requests() {
        assert_eq!(
            request.header_value("Authorization"),
            Some("Bearer synthetic-minimax-key"),
            "{} was asked without the key",
            request.url
        );
    }
}

#[test]
fn a_transport_error_also_falls_back() {
    let scenario = Scenario::load("minimax-ok");
    let domestic = scenario.attempts[0].1.clone();
    let replay = Replay::new(vec![
        Err(HttpError::Timeout),
        Ok(HttpResponse::new(200, domestic)),
    ]);

    let observation = refresh(&account(), &replay).expect("the second host answers");

    assert_eq!(observation.plan.as_deref(), Some("Coding Plan"));
    assert_eq!(replay.requests().len(), 2);
}

#[test]
fn a_key_the_international_host_rejects_is_still_tried_domestically() {
    // A domestic key is the reason the fallback exists: the wrong-region host says
    // "unauthorized" and the right one answers.
    let scenario = Scenario::load("minimax-ok");
    let body = scenario.attempts[0].1.clone();
    let replay = Replay::new(vec![
        response(401, r#"{"error":"unauthorized"}"#),
        Ok(HttpResponse::new(200, body)),
    ]);

    let observation = refresh(&account(), &replay).expect("the domestic host accepts the key");

    assert_eq!(observation.plan.as_deref(), Some("Coding Plan"));
    assert_eq!(host(&replay.requests()[1]), "api.minimaxi.com");
}

// ---------------------------------------------------------------- both hosts failing

#[test]
fn a_failure_that_outlives_both_hosts_says_so() {
    let scenario = Scenario::load("minimax-both-fail");
    let replay = scenario.replay();

    let failure = refresh(&account(), &replay).expect_err("both hosts failed");

    assert_eq!(failure.status, Status::Unavailable);
    assert_eq!(replay.requests().len(), 2, "two attempts, not three");
    for expected in [
        "international",
        "api.minimax.io",
        "domestic",
        "api.minimaxi.com",
    ] {
        assert!(
            failure.message.contains(expected),
            "the message does not mention {expected}: {}",
            failure.message
        );
    }
}

#[test]
fn being_rate_limited_is_its_own_status() {
    let scenario = Scenario::load("minimax-rate-limited");
    let replay = scenario.replay();

    let failure = refresh(&account(), &replay).expect_err("429 twice");

    assert_eq!(failure.status, Status::RateLimited);
    assert_eq!(replay.requests().len(), 2);
    assert!(failure.message.contains("429"), "{}", failure.message);
}

#[test]
fn a_rejected_key_is_unauthenticated() {
    let replay = Replay::new(vec![
        response(401, r#"{"error":"unauthorized"}"#),
        response(401, r#"{"error":"unauthorized"}"#),
    ]);

    let failure = refresh(&account(), &replay).expect_err("401 twice");

    assert_eq!(failure.status, Status::Unauthenticated);
}

#[test]
fn a_transient_error_on_one_host_does_not_become_a_rejected_key() {
    let replay = Replay::new(vec![
        response(503, r#"{"error":"unavailable"}"#),
        response(401, r#"{"error":"unauthorized"}"#),
    ]);

    let failure = refresh(&account(), &replay).expect_err("both hosts failed");

    assert_eq!(
        failure.status,
        Status::Unavailable,
        "an unreachable host outranks a host that never saw a valid request"
    );
}

#[test]
fn a_malformed_success_body_is_unavailable() {
    let replay = Replay::new(vec![response(200, "{not json"), response(200, "{not json")]);

    let failure = refresh(&account(), &replay).expect_err("unreadable body");

    assert_eq!(failure.status, Status::Unavailable);
    assert!(
        failure.message.contains("malformed JSON"),
        "{}",
        failure.message
    );
}

#[test]
fn a_body_without_a_window_list_is_not_read_as_an_empty_plan() {
    let replay = Replay::new(vec![
        response(200, NO_WINDOW_LIST),
        response(200, NO_WINDOW_LIST),
    ]);

    let failure = refresh(&account(), &replay).expect_err("no window list");

    assert_eq!(failure.status, Status::Unavailable);
    assert!(
        failure.message.contains("window list"),
        "the message should say what was missing: {}",
        failure.message
    );
}

#[test]
fn the_providers_own_error_code_is_read_even_under_http_200() {
    let scenario = Scenario::load("minimax-provider-error");
    let replay = scenario.replay();

    let failure = refresh(&account(), &replay).expect_err("code 1004");

    assert_eq!(failure.status, Status::Unauthenticated);
    assert!(failure.message.contains("1004"), "{}", failure.message);
    assert!(
        !failure.message.contains(API_KEY),
        "a diagnostic never carries the key: {}",
        failure.message
    );
}

// ---------------------------------------------------------------- a named host

#[test]
fn a_configured_host_is_the_only_one_asked() {
    let replay = Replay::new(vec![response(500, r#"{"error":"internal error"}"#)]);

    let failure = refresh(&account_on("https://minimax.example.com"), &replay)
        .expect_err("the configured host failed");

    assert_eq!(
        replay.requests().len(),
        1,
        "a named host disables the fallback"
    );
    assert_eq!(failure.status, Status::Unavailable);
    assert!(
        !failure.message.contains("both minimax endpoints"),
        "a single attempt is not described as two: {}",
        failure.message
    );
}

#[test]
fn a_configured_host_gets_the_path_appended_once() {
    let scenario = Scenario::load("minimax-ok");
    let body = scenario.attempts[0].1.clone();
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, body))]);

    refresh(&account_on("https://minimax.example.com/"), &replay).expect("healthy body");

    assert_eq!(
        replay.requests()[0].url,
        "https://minimax.example.com/v1/token_plan/remains"
    );
}

// ---------------------------------------------------------------- credentials

#[test]
fn a_missing_key_is_misconfigured_and_asks_for_nothing() {
    let replay = Replay::new(Vec::new());
    let credential = with_key(None);

    let failure = refresh_with(&account(), &credential, &replay).expect_err("no key");

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(
        replay.requests().is_empty(),
        "a refresh without a key must not reach the network"
    );
}

// ---------------------------------------------------------------- tolerance

#[test]
fn numbers_sent_as_strings_are_still_numbers() {
    let scenario = Scenario::load("minimax-string-numbers");

    let observation = refresh(&account(), &scenario.replay()).expect("strings are values");

    let interval = window(&observation, "interval");
    assert_eq!(interval.duration_secs, Some(5 * 3_600));
    assert_eq!(interval.used_percent, Some(12.0));
    assert_eq!(interval.resets_at, Some(epoch(1_763_000_000)));
    assert_eq!(
        observation.windows.len(),
        1,
        "the weekly window is status 3"
    );
}

#[test]
fn an_unreadable_number_is_unknown_rather_than_fatal() {
    let body = r#"{"data":{"windows":[{"window":"interval","used":"lots","limit":"1000"}]}}"#;
    let replay = Replay::new(vec![response(200, body)]);

    let observation = refresh(&account(), &replay).expect("one odd value is not a failure");

    let interval = window(&observation, "interval");
    assert!(interval.used_percent.is_none(), "no percentage is invented");
    assert!(interval.used.is_none());
    assert_eq!(
        interval.limit.as_ref().map(|limit| limit.value),
        Some(1000.0)
    );
}

// ---------------------------------------------------------------- calibration and fixtures

#[test]
fn the_calibrated_defaults_are_the_ones_the_registry_publishes() {
    let defaults = quorgi_providers::minimax::limits(None);

    assert_eq!(defaults.min_interval_secs, 60);
    assert_eq!(defaults.ttl_secs, 300);
}

#[test]
fn every_minimax_fixture_declares_itself_synthetic() {
    let mut names: Vec<String> = std::fs::read_dir(FIXTURES)
        .expect("fixtures directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.is_dir())
        .filter_map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .filter(|name| name.starts_with("minimax-"))
        .collect();
    names.sort();

    assert!(
        names.len() >= 5,
        "the ticket asks for at least five scenarios, found {names:?}"
    );

    for name in names {
        let scenario = Scenario::load(&name);
        assert!(
            scenario.synthetic,
            "{name} does not declare synthetic = true"
        );
        assert!(
            scenario.shape.contains("not a live capture"),
            "{name} does not say its shape is inferred: {}",
            scenario.shape
        );
        assert!(
            !scenario.attempts.is_empty(),
            "{name} queues no response at all"
        );
    }
}
