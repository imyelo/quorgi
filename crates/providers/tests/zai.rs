//! Z.ai adapter behaviour against synthetic fixture responses.
//!
//! Every fixture is synthetic. No live capture exists yet, so these cases pin the
//! mapping the ticket specifies — provider-named windows, a bare key, a millisecond
//! reset field, lenient numbers — rather than a recorded payload.
//!
//! Each case composes a refresh the way the CLI does: core resolves the credential,
//! the adapter fetches and normalises, and the coordinator's merge is reproduced with
//! [`Snapshot::observed`] / [`Snapshot::failed`] so the assertions read the stored
//! answer rather than a half-built one.

// The shared replay harness serves every adapter's cases; this file uses part of it.
#[allow(dead_code)]
mod support;

use std::path::Path;

use jiff::Timestamp;
use quorgi_core::credential::{self, ResolvedCredential};
use quorgi_core::domain::{
    Account, AccountId, Amount, CredentialKind, CredentialRef, Failure, Observation, ProviderId,
    Snapshot, Status, Unit, WindowKind,
};
use quorgi_providers::FetchContext;
use quorgi_providers::http::{HttpClient, HttpError, HttpResponse};
use quorgi_providers::zai;
use support::{Replay, Scenario};

/// A secret store that never exists: these accounts use a file, so `kind = "secret"`
/// is not in play here.
const NO_SECRETS: &str = "/nonexistent/quorgi-test-secrets.toml";

fn now() -> Timestamp {
    "2026-11-14T00:00:00Z".parse().expect("timestamp")
}

fn at(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

/// The scenario's credential, attributed to Z.ai.
fn account(scenario: &Scenario) -> Account {
    let mut account = scenario.account();
    account.id = AccountId::new("zai-work");
    account.label = "zai-work".to_string();
    account.provider = ProviderId::new("zai");
    account
}

fn account_with_base(scenario: &Scenario, base: &str) -> Account {
    let mut account = account(scenario);
    account
        .options
        .insert("base_url", toml_edit::value(base.to_string()));
    account
}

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
    zai::fetch(account, &context)
}

/// The snapshot the coordinator would store for one attempt.
fn merged(account: &Account, http: &dyn HttpClient, now: Timestamp) -> Snapshot {
    let previous = Snapshot::unrefreshed(account);
    match attempt(account, http, now) {
        Ok(mut observation) => {
            // The coordinator applies C30 on every observation; the helper mirrors it so
            // an adapter test sees the same windows the product would.
            quorgi_core::normalise::ensure_primary(&mut observation.windows);
            Snapshot::observed(account, now, observation)
        }
        Err(failure) => Snapshot::failed(&previous, failure),
    }
}

struct Run {
    snapshot: Snapshot,
    replay: Replay,
}

impl Run {
    fn requests(&self) -> Vec<quorgi_providers::http::HttpRequest> {
        self.replay.requests()
    }
}

fn run(scenario_name: &str) -> Run {
    let scenario = Scenario::load(scenario_name);
    let account = account(&scenario);
    let replay = scenario.replay();
    let snapshot = merged(&account, &replay, now());

    Run { snapshot, replay }
}

/// One refresh whose single answer is a body written in the test, for shapes that do
/// not deserve a fixture of their own.
fn run_body(body: impl Into<Vec<u8>>) -> Run {
    run_response(200, body)
}

fn run_response(status: u16, body: impl Into<Vec<u8>>) -> Run {
    let scenario = Scenario::load("zai-ok");
    let account = account(&scenario);
    let replay = Replay::new(vec![Ok(HttpResponse::new(status, body))]);
    let snapshot = merged(&account, &replay, now());

    Run { snapshot, replay }
}

fn error_message(run: &Run) -> &str {
    &run.snapshot.error.as_ref().expect("an error").message
}

// ZAI-01
#[test]
fn a_full_response_becomes_provider_named_windows() {
    let run = run("zai-ok");
    let snapshot = &run.snapshot;

    assert_eq!(snapshot.status, Status::Ok);
    assert!(snapshot.error.is_none());
    assert_eq!(snapshot.plan.as_deref(), Some("pro"));
    assert_eq!(snapshot.observed_at, Some(now()));

    assert_eq!(snapshot.windows.len(), 3);

    let shortest = &snapshot.windows[0];
    assert_eq!(shortest.id, "five-hour", "the provider's key is the id");
    assert_eq!(
        shortest.name, "5h",
        "the provider's name is the display name"
    );
    assert_eq!(shortest.duration_secs, Some(18_000));
    assert_eq!(shortest.resets_at, Some(at("2026-11-14T05:00:00Z")));
    assert_eq!(shortest.kind, WindowKind::Recurring);
    assert_eq!(shortest.starts_at, None);
    assert_eq!(shortest.expires_at, None);
    assert_eq!(shortest.used_percent, Some(12.0));
    assert_eq!(shortest.remaining_percent, Some(88.0));

    let weekly = &snapshot.windows[1];
    assert_eq!(weekly.id, "weekly");
    assert_eq!(weekly.name, "Weekly");
    assert_eq!(weekly.duration_secs, Some(604_800));
    assert_eq!(weekly.resets_at, Some(at("2026-11-17T00:00:00Z")));
    assert_eq!(weekly.used_percent, Some(46.5));

    let monthly = &snapshot.windows[2];
    assert_eq!(monthly.id, "monthly");
    assert_eq!(monthly.name, "Monthly");
    assert_eq!(monthly.duration_secs, Some(2_592_000));
    assert_eq!(monthly.resets_at, Some(at("2026-12-01T00:00:00Z")));
    assert_eq!(monthly.used_percent, Some(71.0));
    assert_eq!(
        monthly.remaining_percent,
        Some(29.0),
        "remaining is the other side of the same percentage"
    );

    assert!(
        snapshot.balances.is_empty(),
        "the quota endpoint reports no balance, so none is invented"
    );
    assert!(snapshot.reset_cards.is_none());
    assert!(snapshot.source_time.is_none());
    assert_eq!(run.requests().len(), 1, "one refresh is one request");
}

// ZAI-02
#[test]
fn the_request_carries_the_bare_key_and_a_quorgi_user_agent() {
    let run = run("zai-ok");
    let requests = run.requests();

    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(
        request.url,
        "https://api.z.ai/api/monitor/usage/quota/limit"
    );
    assert_eq!(
        request.header_value("Authorization"),
        Some("redacted-zai-key"),
        "Z.ai takes the bare key, without a Bearer prefix"
    );
    assert_eq!(request.header_value("Accept"), Some("application/json"));
    assert!(
        request
            .header_value("User-Agent")
            .is_some_and(|agent| agent.starts_with("quorgi/")),
        "headers: {:?}",
        request.headers
    );
}

// ZAI-03
#[test]
fn the_domestic_host_and_an_account_override_are_honoured() {
    let scenario = Scenario::load("zai-ok");

    for (base, expected) in [
        (
            "https://open.bigmodel.cn",
            "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
        ),
        (
            "https://open.bigmodel.cn/",
            "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
        ),
        (
            "https://api.z.ai/api/monitor/usage/quota/limit",
            "https://api.z.ai/api/monitor/usage/quota/limit",
        ),
        (
            "https://gateway.example.com/zai",
            "https://gateway.example.com/zai/api/monitor/usage/quota/limit",
        ),
    ] {
        let account = account_with_base(&scenario, base);
        let replay = scenario.replay();
        let snapshot = merged(&account, &replay, now());

        assert_eq!(snapshot.status, Status::Ok, "{base}");
        let requests = replay.requests();
        assert_eq!(requests.len(), 1, "{base}");
        assert_eq!(requests[0].url, expected, "{base}");
    }
}

// ZAI-04
#[test]
fn a_missing_or_blank_key_is_misconfigured_before_any_request() {
    let scenario = Scenario::load("zai-ok");

    // Declared without a credential at all: core resolves nothing and the adapter says
    // why, before any socket is considered.
    let mut declared_none = account(&scenario);
    declared_none.credential = CredentialRef {
        kind: CredentialKind::None,
        name: None,
    };
    let replay = scenario.replay();
    let snapshot = merged(&declared_none, &replay, now());

    assert_eq!(snapshot.status, Status::Misconfigured);
    assert!(
        replay.requests().is_empty(),
        "a missing key must not reach the network"
    );
    let message = &snapshot.error.as_ref().expect("error").message;
    assert!(message.contains("API key"), "{message}");

    // A blank key is the same as none: it would only be sent as a rejected header.
    for blank in ["", "   ", "\n"] {
        let credential = ResolvedCredential {
            access_token: Some(blank.to_string()),
            account_id: None,
        };
        let replay = scenario.replay();
        let context = FetchContext {
            http: &replay,
            now: now(),
            credential: &credential,
        };

        let failure = zai::fetch(&declared_none, &context).expect_err("blank key");
        assert_eq!(failure.status, Status::Misconfigured, "{blank:?}");
        assert!(replay.requests().is_empty(), "{blank:?} was sent");
    }
}

// ZAI-05
#[test]
fn a_millisecond_reset_time_is_converted_by_the_fields_meaning() {
    // 60_000 is absurd as an epoch second and ordinary as a millisecond value: the
    // adapter reads the field, not the digit count.
    let run = run_body(
        r#"{"data":{"limits":[{"key":"five-hour","name":"5h","percentage":1,"nextResetTime":60000}]}}"#,
    );

    let window = &run.snapshot.windows[0];
    assert_eq!(window.resets_at, Some(at("1970-01-01T00:01:00Z")));

    // A sentinel zero is not an instant.
    let zero = run_body(
        r#"{"data":{"limits":[{"key":"five-hour","nextResetTime":0,"resetAfterSeconds":120}]}}"#,
    );
    assert_eq!(
        zero.snapshot.windows[0].resets_at,
        Some(at("2026-11-14T00:02:00Z")),
        "a zero millisecond epoch is absent, and the countdown answers instead"
    );
}

// ZAI-06
#[test]
fn a_seconds_typed_time_is_read_as_seconds() {
    let run = run("zai-ok-seconds");
    let windows = &run.snapshot.windows;

    assert_eq!(windows.len(), 2);
    assert_eq!(
        windows[0].resets_at,
        Some(at("2026-11-14T06:00:00Z")),
        "an absolute seconds epoch is not divided again"
    );
    assert_eq!(
        windows[1].resets_at,
        Some(at("2026-11-14T01:00:00Z")),
        "a countdown is measured from the observation moment"
    );
}

// ZAI-07
#[test]
fn the_shortest_window_is_the_primary_one() {
    let run = run("zai-ok");
    assert!(run.snapshot.windows[0].primary, "the 5-hour window leads");
    assert!(!run.snapshot.windows[1].primary);
    assert!(!run.snapshot.windows[2].primary);

    // Order in the body does not decide it: the shortest duration does.
    let reordered = run_body(
        r#"{"data":{"limits":[
            {"key":"monthly","windowSeconds":2592000},
            {"key":"five-hour","windowSeconds":18000}
        ]}}"#,
    );
    assert!(!reordered.snapshot.windows[0].primary);
    assert!(reordered.snapshot.windows[1].primary);

    // With no duration at all, the first window is the representative one.
    let undated = run_body(r#"{"data":{"limits":[{"percentage":1},{"percentage":2}]}}"#);
    assert!(undated.snapshot.windows[0].primary);
    assert!(!undated.snapshot.windows[1].primary);

    // An empty list designates nothing.
    let empty = run_body(r#"{"data":{"limits":[]}}"#);
    assert!(empty.snapshot.windows.is_empty());
}

// ZAI-08
#[test]
fn a_provider_percentage_wins_over_used_and_limit() {
    let run = run("zai-ok");
    let window = &run.snapshot.windows[0];

    // used 200 of 1000 would read 20%; the provider said 12%.
    assert_eq!(window.used_percent, Some(12.0));
    assert_eq!(window.remaining_percent, Some(88.0));
}

// ZAI-09
#[test]
fn an_absent_percentage_is_derived_from_used_and_limit() {
    let missing = run("zai-missing-fields");
    let derived = &missing.snapshot.windows[0];
    assert_eq!(derived.used_percent, Some(25.0));
    assert_eq!(derived.remaining_percent, Some(75.0));

    let seconds = run("zai-ok-seconds");
    let derived = &seconds.snapshot.windows[1];
    assert_eq!(
        derived.used_percent,
        Some(30.0),
        "300000 of 1000000 is thirty percent"
    );
}

// ZAI-10
#[test]
fn a_missing_limit_is_never_invented() {
    let run = run("zai-missing-fields");
    let window = &run.snapshot.windows[1];

    assert_eq!(window.id, "weekly");
    assert_eq!(
        window.used,
        Some(Amount {
            value: 500.0,
            unit: Unit::Unknown,
        })
    );
    assert_eq!(window.limit, None, "the provider sent no bound");
    assert_eq!(window.used_percent, None);
    assert_eq!(window.remaining_percent, None);
    assert_eq!(window.remaining, None);
}

// ZAI-11
#[test]
fn a_window_id_falls_back_to_duration_then_to_the_providers_type() {
    let run = run("zai-missing-fields");
    let windows = &run.snapshot.windows;

    assert_eq!(windows[0].id, "five-hour", "a key is used as sent");
    assert_eq!(windows[2].id, "time-limit", "the type label, slugged");
    assert_eq!(windows[2].name, "TIME_LIMIT", "the provider's own label");
    assert_eq!(windows[3].id, "1d", "the duration, in the model's notation");
    assert_eq!(windows[3].name, "1d", "no name means the id is the name");
    assert_eq!(
        windows[4].id, "window",
        "nothing to name it by, and nothing invented"
    );
}

// ZAI-12
#[test]
fn a_repeated_provider_key_gets_a_suffix() {
    let run = run_body(
        r#"{"data":{"limits":[
            {"key":"five-hour","name":"5h","percentage":1},
            {"key":"five-hour","name":"5h (second)","percentage":2}
        ]}}"#,
    );

    let ids: Vec<&str> = run
        .snapshot
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(ids, ["five-hour", "five-hour-2"]);
}

// ZAI-13
#[test]
fn a_401_is_unauthenticated_and_never_echoes_the_key() {
    let run = run("zai-401");
    let message = error_message(&run);
    let json = serde_json::to_string(&run.snapshot).expect("json");

    assert_eq!(run.snapshot.status, Status::Unauthenticated);
    assert_eq!(run.requests().len(), 1);
    assert!(message.contains("401"), "{message}");
    assert!(message.contains("invalid api key"), "{message}");
    assert!(message.chars().count() <= 200, "{message}");
    assert!(!message.contains("redacted-zai-key"), "{message}");
    assert!(!json.contains("redacted-zai-key"), "{json}");
}

// ZAI-14
#[test]
fn a_429_is_rate_limited_and_retry_after_is_not_data() {
    let run = run("zai-429");
    let message = error_message(&run);

    assert_eq!(run.snapshot.status, Status::RateLimited);
    assert_eq!(run.requests().len(), 1);
    assert!(message.contains("429"), "{message}");
    assert!(
        !message.to_ascii_lowercase().contains("retry-after"),
        "{message}"
    );
    let json = serde_json::to_string(&run.snapshot).expect("json");
    assert!(!json.contains("Retry-After"), "{json}");
}

// ZAI-15
#[test]
fn a_500_is_unavailable_with_the_providers_own_words() {
    let run = run("zai-500");
    let message = error_message(&run);

    assert_eq!(run.snapshot.status, Status::Unavailable);
    assert!(message.contains("HTTP 500"), "{message}");
    assert!(message.contains("internal error"), "{message}");
    assert!(message.chars().count() <= 200, "{message}");
    assert_eq!(run.requests().len(), 1);
}

// ZAI-16
#[test]
fn a_refused_request_under_http_200_is_still_refused() {
    let run = run("zai-body-401");

    assert_eq!(run.snapshot.status, Status::Unauthenticated);
    assert!(run.snapshot.windows.is_empty(), "no quota was granted");
    let message = error_message(&run);
    assert!(message.contains("body code 401"), "{message}");
    assert!(message.contains("invalid api key"), "{message}");
    assert_eq!(run.requests().len(), 1);
}

// ZAI-17
#[test]
fn a_body_that_is_not_json_is_unavailable_and_does_not_quote_the_page() {
    let run = run_body("<html>maintenance</html>");
    let message = error_message(&run);

    assert_eq!(run.snapshot.status, Status::Unavailable);
    assert!(message.contains("malformed JSON"), "{message}");
    assert!(!message.contains("maintenance"), "{message}");
    assert_eq!(run.requests().len(), 1);
}

// ZAI-18
#[test]
fn a_timeout_is_unavailable_and_does_not_leak_the_key() {
    let scenario = Scenario::load("zai-ok");
    let account = account(&scenario);
    let replay = Replay::failing(HttpError::Timeout);
    let snapshot = merged(&account, &replay, now());

    assert_eq!(snapshot.status, Status::Unavailable);
    let message = &snapshot.error.as_ref().expect("error").message;
    assert_eq!(message, "request timed out");
    assert!(!message.contains("redacted-zai-key"));
}

// ZAI-19
#[test]
fn an_empty_or_missing_window_list_is_an_ok_empty_observation() {
    for body in [
        r#"{"code":200,"success":true}"#,
        r#"{"code":200,"success":true,"data":null}"#,
        r#"{"data":{"limits":[]}}"#,
        r#"{"data":{"limits":null}}"#,
        "{}",
    ] {
        let run = run_body(body);

        assert_eq!(run.snapshot.status, Status::Ok, "{body}");
        assert!(run.snapshot.windows.is_empty(), "{body}");
        assert!(run.snapshot.balances.is_empty(), "{body}");
        assert!(run.snapshot.reset_cards.is_none(), "{body}");
        assert!(run.snapshot.plan.is_none(), "{body}");
        assert_eq!(run.requests().len(), 1, "{body}");
    }
}

// ZAI-20
#[test]
fn fields_outside_the_contract_do_not_become_data() {
    let run = run("zai-ok");
    let value = serde_json::to_value(&run.snapshot).expect("snapshot json");

    assert_eq!(run.snapshot.windows.len(), 3);
    assert!(value.get("trace_id").is_none());
    assert!(value.get("spend_control").is_none());
    assert!(value.get("rate_limit_reached_type").is_none());
}

// ZAI-21
#[test]
fn numbers_sent_as_strings_are_read_as_numbers() {
    let run = run("zai-string-numbers");
    let snapshot = &run.snapshot;

    assert_eq!(snapshot.status, Status::Ok, "a string 200 is not a failure");
    assert_eq!(snapshot.plan.as_deref(), Some("max"));

    let shortest = &snapshot.windows[0];
    assert_eq!(shortest.duration_secs, Some(18_000));
    assert_eq!(shortest.used_percent, Some(42.5));
    assert_eq!(shortest.remaining_percent, Some(57.5));
    assert_eq!(shortest.resets_at, Some(at("2026-11-14T05:00:00Z")));
}

// ZAI-22
#[test]
fn an_unreadable_number_is_unknown_not_a_failed_body() {
    let run = run("zai-string-numbers");
    let window = &run.snapshot.windows[1];

    assert_eq!(run.snapshot.status, Status::Ok);
    assert_eq!(run.snapshot.windows.len(), 2, "the window itself survives");
    assert_eq!(window.id, "weekly");
    assert_eq!(window.duration_secs, Some(604_800));
    assert_eq!(window.used_percent, None, "\"n/a\" is not a percentage");
    assert_eq!(window.resets_at, None, "\"\" is not an instant");
}

// The adapter's own defaults, observed through the registry-facing helper.
#[test]
fn the_registered_limits_are_the_adapter_defaults() {
    let defaults = quorgi_providers::limits(zai::ID, None).expect("registered");

    assert_eq!(defaults.min_interval_secs, 60);
    assert_eq!(defaults.ttl_secs, 300);
}
