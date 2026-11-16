//! The MiniMax adapter, as a caller can observe it.
//!
//! The shape every synthetic scenario uses is the one the live capture measured on
//! 2026-11-14; only the values are made up. `recorded/minimax-2026-11-14/` holds the
//! real answer, and the tests against it check structure rather than numbers, because
//! quotas move between captures.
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
    Account, AccountId, Balance, CredentialKind, CredentialRef, Failure, Observation, ProviderId,
    Status, Unit, Window,
};
use quorgi_providers::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
use quorgi_providers::{FetchContext, fetch};
use toml_edit::Table;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const API_KEY: &str = "synthetic-minimax-key";
const RECORDED: &str = "recorded/minimax-2026-11-14";
const NO_WINDOW_LIST: &str = r#"{"base_resp":{"status_code":0,"status_msg":"success"}}"#;
/// A healthy model row plus a credit count at the root, the place the field was seen.
const CREDITS_BODY: &str = r#"{
  "base_resp": {"status_code": 0, "status_msg": "success"},
  "points_balance": "14000",
  "model_remains": [{
    "model_name": "general",
    "end_time": 1794657600000,
    "weekly_end_time": 1794758400000,
    "current_interval_status": 2,
    "current_interval_remaining_percent": 70,
    "current_weekly_status": 1,
    "current_weekly_remaining_percent": 40
  }]
}"#;
/// The same count inside a `data` wrapper, under one of the alias names.
const WRAPPED_CREDITS_BODY: &str = r#"{
  "base_resp": {"status_code": 0, "status_msg": "success"},
  "data": {"credits_balance": 250},
  "model_remains": [{
    "model_name": "general",
    "current_interval_status": 2,
    "current_interval_remaining_percent": 70
  }]
}"#;
const ALL_NOT_APPLICABLE: &str = r#"{"base_resp":{"status_code":0,"status_msg":"success"},"model_remains":[{"model_name":"general","current_interval_status":3,"current_weekly_status":3}]}"#;

/// The captured reset moments, so the epoch-unit assertion is readable.
const INTERVAL_RESET_SECS: i64 = 1_794_657_600;
const WEEKLY_RESET_SECS: i64 = 1_794_758_400;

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

fn recorded_body() -> Vec<u8> {
    let path = Path::new(FIXTURES).join(RECORDED).join("remains.json");
    std::fs::read(&path).unwrap_or_else(|error| panic!("reading {}: {error}", path.display()))
}

fn recorded_meta() -> String {
    let path = Path::new(FIXTURES).join(RECORDED).join("meta.toml");
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()))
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
    let mut observation = refresh_with(account, &credential, http)?;
    // The coordinator applies C30 on every observation; the helper mirrors it so an
    // adapter test sees the same windows the product would.
    quorgi_core::normalise::ensure_primary(&mut observation.windows);
    Ok(observation)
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

fn ids(observation: &Observation) -> Vec<&str> {
    observation
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect()
}

// ---------------------------------------------------------------- a healthy model

#[test]
fn a_healthy_model_reports_its_interval_and_weekly_windows() {
    let scenario = Scenario::load("minimax-ok");
    let replay = scenario.replay();

    let observation = refresh(&account(), &replay).expect("a healthy body is an answer");

    assert_eq!(
        observation.plan, None,
        "the captured body names no plan, so none is invented"
    );
    assert_eq!(
        ids(&observation),
        vec!["general-interval", "general-weekly"],
        "a model's windows are named for the model and the span"
    );
    assert_eq!(
        replay.requests().len(),
        1,
        "the international host answered"
    );
}

#[test]
fn each_window_is_named_for_its_model_and_its_length() {
    let scenario = Scenario::load("minimax-ok");
    let observation = refresh(&account(), &scenario.replay()).expect("healthy body");

    let interval = window(&observation, "general-interval");
    assert_eq!(interval.name, "general · 5h");
    assert_eq!(interval.duration_secs, Some(5 * 3_600));

    let weekly = window(&observation, "general-weekly");
    assert_eq!(weekly.name, "general · 7d");
    assert_eq!(weekly.duration_secs, Some(7 * 86_400));
}

#[test]
fn the_interval_window_is_the_primary_one() {
    let scenario = Scenario::load("minimax-ok");
    let observation = refresh(&account(), &scenario.replay()).expect("healthy body");

    assert!(window(&observation, "general-interval").primary);
    assert!(!window(&observation, "general-weekly").primary);
}

#[test]
fn a_reset_moment_is_read_from_the_millisecond_end_time() {
    let scenario = Scenario::load("minimax-ok");
    let observation = refresh(&account(), &scenario.replay()).expect("healthy body");

    assert_eq!(
        window(&observation, "general-interval").resets_at,
        Some(epoch(INTERVAL_RESET_SECS)),
        "end_time is milliseconds, not seconds"
    );
    assert_eq!(
        window(&observation, "general-weekly").resets_at,
        Some(epoch(WEEKLY_RESET_SECS)),
        "weekly_end_time is the week's reset"
    );
}

#[test]
fn the_remaining_share_is_authoritative_and_used_is_its_complement() {
    let scenario = Scenario::load("minimax-ok");
    let observation = refresh(&account(), &scenario.replay()).expect("healthy body");

    let interval = window(&observation, "general-interval");
    assert_eq!(interval.remaining_percent, Some(0.0));
    assert_eq!(interval.used_percent, Some(100.0));

    let weekly = window(&observation, "general-weekly");
    assert_eq!(weekly.remaining_percent, Some(46.0));
    assert_eq!(weekly.used_percent, Some(54.0));
}

#[test]
fn the_zero_counts_are_not_read_as_amounts() {
    let scenario = Scenario::load("minimax-ok");
    let observation = refresh(&account(), &scenario.replay()).expect("healthy body");

    for id in ["general-interval", "general-weekly"] {
        let window = window(&observation, id);
        assert!(
            window.used.is_none() && window.limit.is_none() && window.remaining.is_none(),
            "{id} carries a count the provider did not mean"
        );
    }
}

#[test]
fn two_models_produce_their_own_windows_and_are_never_merged() {
    let scenario = Scenario::load("minimax-multi-model");
    let observation = refresh(&account(), &scenario.replay()).expect("healthy body");

    assert_eq!(
        ids(&observation),
        vec![
            "general-interval",
            "general-weekly",
            "video-interval",
            "video-weekly"
        ],
        "one row per model, in the provider's order"
    );

    assert_eq!(
        window(&observation, "general-weekly").remaining_percent,
        Some(46.0)
    );
    assert_eq!(
        window(&observation, "video-weekly").remaining_percent,
        Some(80.0),
        "the video row keeps its own number"
    );
    assert_eq!(
        window(&observation, "video-interval").remaining_percent,
        Some(100.0)
    );
    assert_eq!(
        window(&observation, "video-interval").resets_at,
        Some(epoch(1_794_672_000)),
        "the video interval resets on its own clock"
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

    assert_eq!(
        ids(&observation),
        vec!["general-weekly"],
        "the interval window is gone"
    );
    assert!(
        window(&observation, "general-weekly")
            .used_percent
            .is_some(),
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
    let body =
        r#"{"model_remains":[{"model_name":"general","current_interval_remaining_percent":75}]}"#;
    let replay = Replay::new(vec![response(200, body)]);

    let observation = refresh(&account(), &replay).expect("a window without a status counts");

    assert_eq!(
        ids(&observation),
        vec!["general-interval", "general-weekly"],
        "an absent status renders the window; only an explicit 3 removes it"
    );
    assert_eq!(
        window(&observation, "general-interval").used_percent,
        Some(25.0)
    );
}

// ---------------------------------------------------------------- the fallback

#[test]
fn a_failing_international_host_falls_back_to_the_domestic_one() {
    let scenario = Scenario::load("minimax-fallback");
    let replay = scenario.replay();

    let observation = refresh(&account(), &replay).expect("the second host answers");

    // The percentages come from the domestic body, so this answer can only have been
    // produced after the first attempt failed.
    assert_eq!(observation.windows.len(), 2);
    assert_eq!(
        window(&observation, "general-weekly").remaining_percent,
        Some(90.0)
    );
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

    assert_eq!(observation.windows.len(), 2);
    assert_eq!(replay.requests().len(), 2);
}

#[test]
fn a_key_the_international_host_rejects_is_still_tried_domestically() {
    // A domestic key is the reason the fallback exists: the wrong-region host says
    // "unauthorized" and the right one answers. This is also how the capture was
    // recorded: the key belongs to the domestic host.
    let scenario = Scenario::load("minimax-ok");
    let body = scenario.attempts[0].1.clone();
    let replay = Replay::new(vec![
        response(401, r#"{"error":"unauthorized"}"#),
        Ok(HttpResponse::new(200, body)),
    ]);

    let observation = refresh(&account(), &replay).expect("the domestic host accepts the key");

    assert_eq!(observation.windows.len(), 2);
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

#[test]
fn a_throttling_provider_code_is_rate_limited() {
    let body = r#"{"base_resp":{"status_code":1013,"status_msg":"rate limit exceeded"}}"#;
    let replay = Replay::new(vec![response(200, body), response(200, body)]);

    let failure = refresh(&account(), &replay).expect_err("code 1013");

    assert_eq!(failure.status, Status::RateLimited);
    assert!(failure.message.contains("1013"), "{}", failure.message);
}

#[test]
fn a_code_with_no_known_meaning_is_unavailable_and_quoted() {
    let body = r#"{"base_resp":{"status_code":2001,"status_msg":"plan expired"}}"#;
    let replay = Replay::new(vec![response(200, body), response(200, body)]);

    let failure = refresh(&account(), &replay).expect_err("code 2001");

    assert_eq!(failure.status, Status::Unavailable);
    assert!(
        failure.message.contains("2001") && failure.message.contains("plan expired"),
        "the wording names the code and the provider's own message: {}",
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
fn a_bare_origin_reaches_the_endpoint_once() {
    // `base_url` is `https://api.minimaxi.com`, not the full path, and both spellings a
    // person writes reach the same address.
    for base in ["https://api.minimaxi.com", "https://api.minimaxi.com/"] {
        let body = Scenario::load("minimax-ok").attempts[0].1.clone();
        let replay = Replay::new(vec![Ok(HttpResponse::new(200, body))]);

        refresh(&account_on(base), &replay).expect("healthy body");

        let url = &replay.requests()[0].url;
        assert_eq!(url, "https://api.minimaxi.com/v1/token_plan/remains");
        assert_eq!(
            url.matches("/v1/token_plan/remains").count(),
            1,
            "the path is appended once, from an origin"
        );
    }
}

#[test]
fn a_path_shaped_base_url_reaches_the_endpoint_once() {
    // The field produced a 404: the base already carried the endpoint path and the
    // adapter appended it again. The shared join keeps the path once, so the same
    // configuration now reaches the address the provider serves.
    let body = Scenario::load("minimax-ok").attempts[0].1.clone();
    for base in [
        "https://api.minimaxi.com/v1/token_plan/remains",
        "https://api.minimaxi.com/v1/token_plan/remains/",
    ] {
        let replay = Replay::new(vec![Ok(HttpResponse::new(200, body.clone()))]);

        refresh(&account_on(base), &replay).expect("healthy body");

        let url = &replay.requests()[0].url;
        assert_eq!(url, "https://api.minimaxi.com/v1/token_plan/remains");
        assert_eq!(url.matches("/v1/token_plan/remains").count(), 1);
    }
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

    assert_eq!(
        ids(&observation),
        vec!["general-interval"],
        "the weekly window is status \"3\""
    );

    let interval = window(&observation, "general-interval");
    assert_eq!(interval.remaining_percent, Some(12.0));
    assert_eq!(interval.used_percent, Some(88.0));
    assert_eq!(interval.resets_at, Some(epoch(INTERVAL_RESET_SECS)));
    assert_eq!(interval.duration_secs, Some(5 * 3_600));
}

#[test]
fn an_unreadable_number_is_unknown_rather_than_fatal() {
    let body = r#"{"model_remains":[{"model_name":"general","current_interval_status":1,"current_interval_remaining_percent":"lots"}]}"#;
    let replay = Replay::new(vec![response(200, body)]);

    let observation = refresh(&account(), &replay).expect("one odd value is not a failure");

    let interval = window(&observation, "general-interval");
    assert!(
        interval.remaining_percent.is_none() && interval.used_percent.is_none(),
        "no percentage is invented"
    );
    assert!(interval.resets_at.is_none());
}

// ---------------------------------------------------------------- credits

#[test]
fn a_credit_count_on_the_body_becomes_a_balance_in_credits() {
    let replay = Replay::new(vec![response(200, CREDITS_BODY)]);

    let observation = refresh(&account_on("https://api.minimaxi.com"), &replay).expect("an answer");

    assert_eq!(
        observation.balances,
        vec![Balance {
            value: 14_000.0,
            unit: Unit::Credits,
        }],
        "a count is a count: it is not money and it is not a window"
    );
    assert_eq!(
        ids(&observation),
        vec!["general-interval", "general-weekly"],
        "the credit count costs no window"
    );
    assert_eq!(replay.requests().len(), 1, "credits cost no extra request");
}

#[test]
fn a_credit_count_under_a_data_wrapper_is_read_too() {
    let replay = Replay::new(vec![response(200, WRAPPED_CREDITS_BODY)]);

    let observation = refresh(&account_on("https://api.minimaxi.com"), &replay).expect("an answer");

    assert_eq!(
        observation.balances,
        vec![Balance {
            value: 250.0,
            unit: Unit::Credits,
        }]
    );
}

#[test]
fn the_capture_reports_no_credits_and_that_is_not_zero() {
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, recorded_body()))]);

    let observation =
        refresh(&account_on("https://api.minimaxi.com"), &replay).expect("the capture");

    assert!(
        observation.balances.is_empty(),
        "a body with no credit field says nothing about credits: {:?}",
        observation.balances
    );
    assert!(!observation.windows.is_empty(), "the windows still arrive");
}

// ---------------------------------------------------------------- the capture

// MMX-01
#[test]
fn the_capture_normalises_to_the_measured_windows() {
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, recorded_body()))]);

    let observation = refresh(&account_on("https://api.minimaxi.com"), &replay)
        .expect("the captured body is an answer");

    assert_eq!(
        ids(&observation),
        vec!["general-interval", "general-weekly"],
        "video has both statuses at 3, so it yields no window"
    );
    assert_eq!(
        window(&observation, "general-interval").name,
        "general · 5h"
    );
    assert_eq!(window(&observation, "general-weekly").name, "general · 7d");

    for id in ["general-interval", "general-weekly"] {
        let window = window(&observation, id);
        let remaining = window
            .remaining_percent
            .unwrap_or_else(|| panic!("{id} has no remaining share"));
        assert!(
            (0.0..=100.0).contains(&remaining),
            "{id}: {remaining} is outside a percentage"
        );
        assert_eq!(
            window.used_percent,
            Some(100.0 - remaining),
            "{id} keeps both sides of the same window consistent"
        );
        assert!(
            window.resets_at.is_some(),
            "{id} has no reset moment despite the capture's end_time"
        );
    }

    assert_eq!(
        observation
            .windows
            .iter()
            .filter(|window| window.primary)
            .count(),
        1,
        "one account has one primary window"
    );
}

#[test]
fn the_capture_is_fetched_from_the_domestic_host_at_the_full_path() {
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, recorded_body()))]);

    refresh(&account_on("https://api.minimaxi.com"), &replay).expect("the capture");

    let requests = replay.requests();
    assert_eq!(requests.len(), 1, "a named host is asked once");
    assert_eq!(
        requests[0].url, "https://api.minimaxi.com/v1/token_plan/remains",
        "the base is an origin and the path is appended once"
    );
}

#[test]
fn the_capture_says_it_is_a_real_capture() {
    let meta = recorded_meta();

    for expected in [
        "synthetic = false",
        "recorded = true",
        "recorded_on = \"2026-11-14\"",
        "request_header = \"Authorization: Bearer <key>\"",
        "https://api.minimaxi.com/v1/token_plan/remains",
        "redaction = ",
    ] {
        assert!(
            meta.contains(expected),
            "the meta does not record {expected}: {meta}"
        );
    }
    assert!(
        !meta.contains(API_KEY),
        "the recorded meta never carries a key"
    );
}

// MMX-02
#[test]
fn the_capture_has_the_measured_shape_and_no_identifier() {
    let body = recorded_body();
    let doc: serde_json::Value = serde_json::from_slice(&body).expect("the capture is JSON");

    assert!(
        doc.get("base_resp").is_some(),
        "the envelope is flat: base_resp at the root"
    );
    assert!(
        doc.get("data").is_none(),
        "the inferred data wrapper does not exist"
    );

    let rows = doc["model_remains"]
        .as_array()
        .expect("model_remains is an array");
    assert_eq!(rows.len(), 2, "the account had two model rows");

    for row in rows {
        let name = row["model_name"].as_str().expect("every row names a model");
        assert!(!name.is_empty(), "a model row with a blank name");
        for key in [
            "end_time",
            "weekly_end_time",
            "current_interval_status",
            "current_weekly_status",
            "current_interval_remaining_percent",
            "current_weekly_remaining_percent",
        ] {
            assert!(row.get(key).is_some(), "{name} lacks {key}");
        }
        assert!(
            row["end_time"].as_i64().expect("a numeric end_time") > 1_000_000_000_000,
            "{name}: end_time is milliseconds, and this capture proves it"
        );
    }

    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains("@"), "the capture carries an email");
    assert!(
        !text.contains("Bearer") && !text.contains("Authorization"),
        "the capture carries a header value"
    );
}

// ---------------------------------------------------------------- calibration and fixtures

#[test]
fn the_calibrated_defaults_are_the_ones_the_registry_publishes() {
    let defaults = quorgi_providers::limits(quorgi_providers::minimax::ID, None)
        .expect("minimax is a registered provider");

    assert_eq!(defaults.min_interval_secs, 60);
    assert_eq!(defaults.ttl_secs, 300);
}

#[test]
fn every_synthetic_minimax_fixture_declares_itself_synthetic() {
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
            "{name} does not say where its shape came from: {}",
            scenario.shape
        );
        assert!(
            !scenario.attempts.is_empty(),
            "{name} queues no response at all"
        );
    }
}
