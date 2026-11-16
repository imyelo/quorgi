//! Z.ai adapter behaviour against one recorded capture and synthetic variants.
//!
//! `tests/fixtures/recorded/zai-2026-11-14/` holds a real 200 from
//! `open.bigmodel.cn`. The other fixtures are synthetic variants of that measured
//! shape: `unit` 3 and 6, `usage` / `currentValue` / `remaining`, a millisecond reset
//! field, lenient numbers. Its `balance.json` is the account report from the same key,
//! captured the next day, where the account holds a real zero.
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
    Account, AccountId, Amount, Balance, CredentialKind, CredentialRef, Failure, Observation,
    ProviderId, Snapshot, Status, Unit, WindowKind,
};
use quorgi_providers::FetchContext;
use quorgi_providers::http::{HttpClient, HttpError, HttpResponse};
use quorgi_providers::zai;
use support::{Replay, Scenario};

/// The real capture of 2026-11-14, replayed structurally.
const RECORDED: &str = "recorded/zai-2026-11-14";

/// An answered reset list with no cards, for cases about the account report.
const EMPTY_RESET_LIST: &str =
    r#"{"code":200,"success":true,"data":{"fiveHourResets":[],"weekResets":[]}}"#;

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

fn recorded_body() -> Vec<u8> {
    std::fs::read(support::fixture(RECORDED, "usage.json")).expect("the recorded body")
}

fn recorded_reset_body() -> Vec<u8> {
    std::fs::read(support::fixture(RECORDED, "reset-cards.json")).expect("the recorded reset body")
}

fn recorded_balance_body() -> Vec<u8> {
    std::fs::read(support::fixture(RECORDED, "balance.json")).expect("the recorded balance body")
}

fn recorded_meta() -> String {
    std::fs::read_to_string(support::fixture(RECORDED, "meta.toml")).expect("the recorded meta")
}

/// One refresh of the real capture — quota, the reset list, the account report — with
/// the fixture account's placeholder key. The capture came from the mainland host, so
/// the account names it.
fn run_recorded() -> Run {
    let scenario = Scenario::load("zai-ok");
    let account = account_with_base(&scenario, "https://open.bigmodel.cn");
    let replay = Replay::new(vec![
        Ok(HttpResponse::new(200, recorded_body())),
        Ok(HttpResponse::new(200, recorded_reset_body())),
        Ok(HttpResponse::new(200, recorded_balance_body())),
    ]);
    let snapshot = merged(&account, &replay, now());

    Run { snapshot, replay }
}

/// One refresh of `zai-ok`'s quota followed by a reset-list answer written here.
fn run_with_reset(reset: Result<HttpResponse, HttpError>) -> Run {
    let scenario = Scenario::load("zai-ok");
    let account = account(&scenario);
    let replay = Replay::new(vec![
        Ok(HttpResponse::new(200, scenario.body.clone())),
        reset,
    ]);
    let snapshot = merged(&account, &replay, now());

    Run { snapshot, replay }
}

fn run_with_reset_body(body: impl Into<Vec<u8>>) -> Run {
    run_with_reset(Ok(HttpResponse::new(200, body)))
}

/// One refresh of `zai-ok`'s quota and an empty reset list, with the account report
/// answer written here.
fn run_with_balance(balance: Result<HttpResponse, HttpError>) -> Run {
    let scenario = Scenario::load("zai-ok");
    let account = account(&scenario);
    let replay = Replay::new(vec![
        Ok(HttpResponse::new(200, scenario.body.clone())),
        Ok(HttpResponse::new(200, EMPTY_RESET_LIST.as_bytes())),
        balance,
    ]);
    let snapshot = merged(&account, &replay, now());

    Run { snapshot, replay }
}

fn run_with_balance_body(body: impl Into<Vec<u8>>) -> Run {
    run_with_balance(Ok(HttpResponse::new(200, body)))
}

/// One refresh of a balance scenario, on a chosen base.
fn run_balance_on(scenario_name: &str, base: &str) -> Run {
    let scenario = Scenario::load(scenario_name);
    let account = account_with_base(&scenario, base);
    let replay = scenario.replay();
    let snapshot = merged(&account, &replay, now());

    Run { snapshot, replay }
}

// ZAI-01
#[test]
fn a_full_response_becomes_a_five_hour_and_a_weekly_window() {
    let run = run("zai-ok");
    let snapshot = &run.snapshot;

    assert_eq!(snapshot.status, Status::Ok);
    assert!(snapshot.error.is_none());
    assert_eq!(snapshot.plan.as_deref(), Some("pro"));
    assert_eq!(snapshot.observed_at, Some(now()));

    assert_eq!(
        snapshot.windows.len(),
        2,
        "the measured account reports two windows"
    );

    let five_hour = &snapshot.windows[0];
    assert_eq!(five_hour.id, "5h", "unit 3 is the 5-hour window");
    assert_eq!(
        five_hour.name, "5h",
        "the duration names the window; `CREDIT_LIMIT` is a category"
    );
    assert_eq!(five_hour.duration_secs, Some(18_000));
    assert_eq!(
        five_hour.resets_at, None,
        "the 5-hour window carried no reset field"
    );
    assert_eq!(five_hour.kind, WindowKind::Recurring);
    assert_eq!(five_hour.starts_at, None);
    assert_eq!(five_hour.expires_at, None);
    assert_eq!(five_hour.used_percent, Some(12.0));
    assert_eq!(five_hour.remaining_percent, Some(88.0));
    assert_eq!(
        five_hour.used,
        Some(Amount {
            value: 200.0,
            unit: Unit::Unknown,
        }),
        "currentValue is the used count"
    );
    assert_eq!(
        five_hour.limit,
        Some(Amount {
            value: 1000.0,
            unit: Unit::Unknown,
        }),
        "usage is the window's limit"
    );
    assert_eq!(
        five_hour.remaining,
        Some(Amount {
            value: 800.0,
            unit: Unit::Unknown,
        })
    );

    let weekly = &snapshot.windows[1];
    assert_eq!(weekly.id, "7d", "unit 6 is the weekly window");
    assert_eq!(weekly.name, "7d");
    assert_eq!(weekly.duration_secs, Some(604_800));
    assert_eq!(weekly.resets_at, Some(at("2026-11-17T00:00:00Z")));
    assert_eq!(weekly.used_percent, Some(46.5));
    assert_eq!(
        weekly.remaining,
        Some(Amount {
            value: 5350.0,
            unit: Unit::Unknown,
        })
    );

    assert!(
        snapshot.balances.is_empty(),
        "the queued answers carry no account report, so no balance is invented"
    );
    assert!(snapshot.reset_cards.is_none());
    assert!(snapshot.source_time.is_none());
    assert_eq!(
        run.requests().len(),
        3,
        "a successful quota call is followed by the reset list and the account report"
    );
}

// ZAI-02
#[test]
fn the_request_carries_the_bare_key_and_a_quorgi_user_agent() {
    let run = run("zai-ok");
    let requests = run.requests();

    assert_eq!(requests.len(), 3);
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

    for (base, expected, expected_reset, expected_balance) in [
        (
            "https://open.bigmodel.cn",
            "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
            "https://open.bigmodel.cn/api/biz/customer-package-reset/list?targetType=PERSONAL",
            "https://open.bigmodel.cn/api/biz/account/query-customer-account-report",
        ),
        (
            "https://open.bigmodel.cn/",
            "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
            "https://open.bigmodel.cn/api/biz/customer-package-reset/list?targetType=PERSONAL",
            "https://open.bigmodel.cn/api/biz/account/query-customer-account-report",
        ),
        (
            "https://api.z.ai/api/monitor/usage/quota/limit",
            "https://api.z.ai/api/monitor/usage/quota/limit",
            "https://api.z.ai/api/biz/customer-package-reset/list?targetType=PERSONAL",
            "https://api.z.ai/api/biz/account/query-customer-account-report",
        ),
        (
            "https://gateway.example.com/zai",
            "https://gateway.example.com/zai/api/monitor/usage/quota/limit",
            "https://gateway.example.com/zai/api/biz/customer-package-reset/list?targetType=PERSONAL",
            "https://gateway.example.com/zai/api/biz/account/query-customer-account-report",
        ),
    ] {
        let account = account_with_base(&scenario, base);
        let replay = scenario.replay();
        let snapshot = merged(&account, &replay, now());

        assert_eq!(snapshot.status, Status::Ok, "{base}");
        let requests = replay.requests();
        assert_eq!(requests.len(), 3, "{base}");
        assert_eq!(requests[0].url, expected, "{base}");
        assert_eq!(requests[1].url, expected_reset, "{base}");
        assert_eq!(requests[2].url, expected_balance, "{base}");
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
            expires_at: None,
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

    // Order in the body does not decide it: the shortest duration does.
    let reordered = run_body(
        r#"{"data":{"limits":[
            {"type":"CREDIT_LIMIT","unit":6,"percentage":1},
            {"type":"CREDIT_LIMIT","unit":3,"percentage":2}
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

    assert_eq!(window.id, "7d");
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

    assert_eq!(windows[0].id, "5h", "unit 3, not a provider key");
    assert_eq!(
        windows[0].name, "5h",
        "the duration names it, and `CREDIT_LIMIT` does not"
    );
    assert_eq!(
        windows[2].id, "time-limit",
        "no unit, so the type label is slugged"
    );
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
        assert!(
            run.snapshot.reset_cards.is_none(),
            "{body}: the queued reset answer is absent, so the detail stays unknown"
        );
        assert!(run.snapshot.plan.is_none(), "{body}");
        assert_eq!(
            run.requests().len(),
            3,
            "{body}: the quota call succeeded, so both details were attempted"
        );
    }
}

// ZAI-20
#[test]
fn fields_outside_the_contract_do_not_become_data() {
    let run = run("zai-ok");
    let value = serde_json::to_value(&run.snapshot).expect("snapshot json");

    assert_eq!(run.snapshot.windows.len(), 2);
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
    assert_eq!(shortest.id, "5h", "a string unit is still the enum");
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
    assert_eq!(window.id, "7d");
    assert_eq!(window.duration_secs, Some(604_800));
    assert_eq!(window.used_percent, None, "\"n/a\" is not a percentage");
    assert_eq!(window.resets_at, None, "\"\" is not an instant");
}

// ZAI-23
#[test]
fn the_recorded_capture_is_the_five_hour_and_weekly_windows() {
    let run = run_recorded();
    let snapshot = &run.snapshot;

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(snapshot.plan.as_deref(), Some("lite"));
    assert_eq!(
        run.requests().len(),
        3,
        "the capture is a quota call, a reset-list call and an account report"
    );

    let ids: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(ids, ["5h", "7d"], "unit 3 and 6, not CREDIT_LIMIT");

    let five_hour = &snapshot.windows[0];
    assert_eq!(five_hour.name, "5h");
    assert_eq!(five_hour.duration_secs, Some(18_000));
    assert_eq!(five_hour.resets_at, None);
    assert_eq!(five_hour.used_percent, Some(0.0));
    assert_eq!(five_hour.remaining_percent, Some(100.0));
    assert_eq!(
        five_hour.used,
        Some(Amount {
            value: 0.0,
            unit: Unit::Unknown,
        })
    );
    assert_eq!(
        five_hour.limit,
        Some(Amount {
            value: 2000.0,
            unit: Unit::Unknown,
        })
    );
    assert_eq!(
        five_hour.remaining,
        Some(Amount {
            value: 2000.0,
            unit: Unit::Unknown,
        })
    );
    assert!(
        five_hour.primary,
        "the capture marks no window; shortest wins"
    );

    let weekly = &snapshot.windows[1];
    assert_eq!(weekly.name, "7d");
    assert_eq!(weekly.duration_secs, Some(604_800));
    assert_eq!(weekly.resets_at, Some(at("2026-11-18T11:42:49.983Z")));
    assert_eq!(
        weekly.used_percent,
        Some(18.0),
        "18 used, and 8181 of 10000 left"
    );
    assert_eq!(weekly.remaining_percent, Some(82.0));
    assert_eq!(
        weekly.used,
        Some(Amount {
            value: 1818.0,
            unit: Unit::Unknown,
        })
    );
    assert_eq!(
        weekly.limit,
        Some(Amount {
            value: 10000.0,
            unit: Unit::Unknown,
        })
    );
    assert_eq!(
        weekly.remaining,
        Some(Amount {
            value: 8181.0,
            unit: Unit::Unknown,
        })
    );

    assert!(
        snapshot
            .windows
            .iter()
            .all(|window| window.name != "CREDIT_LIMIT"),
        "type is a category, not a display name"
    );
    // The account report captured from the same key says the account holds a real zero,
    // written 0E-9: a balance row with nothing in it, not an absent one.
    assert_eq!(
        snapshot.balances,
        vec![Balance {
            value: 0.0,
            unit: Unit::Usd {
                currency: "CNY".to_string(),
            },
        }],
        "the domestic host bills in yuan, and zero is a balance"
    );
    assert!(
        snapshot.source_time.is_none(),
        "the provider sends no observation time"
    );

    // The replay also answers the reset list captured the next day: three weekly cards
    // are available and one 5-hour card is spent, so only the three are counted.
    let reset_cards = snapshot
        .reset_cards
        .as_ref()
        .expect("the reset list answered");
    assert_eq!(reset_cards.count, 3);
    let cards = reset_cards.cards.as_ref().expect("the cards were listed");
    assert_eq!(cards.len(), 3, "the unavailable 5-hour entry is excluded");
    for card in cards {
        assert_eq!(card.expires_at, Some(at("2026-12-22T15:59:59Z")));
        assert_eq!(
            card.status, "available",
            "status is availability, not the grant type"
        );
    }
}

// ZAI-24
#[test]
fn the_recorded_fixture_says_it_is_a_real_capture_and_names_the_bare_key_header() {
    let meta = recorded_meta();

    assert!(meta.contains("synthetic = false"), "{meta}");
    assert!(meta.contains("recorded = true"), "{meta}");
    assert!(meta.contains("recorded_on = \"2026-11-14\""), "{meta}");
    assert!(meta.contains("http_status = 200"), "{meta}");
    assert!(
        meta.contains("reset_cards_status = 200"),
        "the detail endpoint's status is recorded"
    );
    assert!(
        meta.contains("balance_status = 200")
            && meta.contains("balance_recorded_on = \"2026-11-15\""),
        "the account report is recorded too"
    );
    assert!(meta.contains("redaction = "), "the redaction is recorded");
    let header = meta
        .lines()
        .find(|line| line.starts_with("request_header"))
        .expect("the header scheme is recorded");
    assert!(
        header.contains("bare key") && !header.contains("Bearer"),
        "no Bearer prefix: {header}"
    );

    for body in [recorded_body(), recorded_balance_body()] {
        let body = String::from_utf8(body).expect("the capture is UTF-8");
        assert!(!body.contains('@'), "an email survived: {body}");
        assert!(
            !body.contains("Bearer") && !body.contains("Authorization"),
            "the body carries no credential: {body}"
        );
    }
}

// ZAI-25
#[test]
fn an_empty_reset_list_is_zero_cards_and_an_absent_bucket_is_empty_too() {
    for body in [
        r#"{"code":200,"success":true,"data":{"fiveHourResets":[],"weekResets":[]}}"#,
        // An API that omits an empty bucket still described the list.
        r#"{"code":200,"success":true,"data":{"weekResets":[]}}"#,
        r#"{"code":200,"success":true,"data":{"fiveHourResets":[]}}"#,
    ] {
        let run = run_with_reset_body(body);
        let snapshot = &run.snapshot;

        assert_eq!(snapshot.status, Status::Ok, "{body}");
        assert!(snapshot.error.is_none(), "{body}");
        let reset_cards = snapshot.reset_cards.as_ref().expect("an answered list");
        assert_eq!(reset_cards.count, 0, "{body}");
        assert_eq!(
            reset_cards.cards.as_ref().map(Vec::len),
            Some(0),
            "{body}: an answer of none is an empty list, not unknown"
        );
        assert!(reset_cards.cards.is_some(), "{body}");
        assert_eq!(
            run.requests().len(),
            3,
            "{body}: the account report was asked for too"
        );
    }
}

// ZAI-26
#[test]
fn only_unavailable_reset_cards_are_counted_out() {
    let run = run_with_reset_body(
        r#"{"code":200,"success":true,"data":{
            "fiveHourResets":[
                {"recordId":1,"grantType":"DIRECT","expireTime":"2026-11-15 21:53:38","available":false}
            ],
            "weekResets":[
                {"recordId":9,"grantType":"GLOBAL","expireTime":"2026-12-22 23:59:59","available":false}
            ]
        }}"#,
    );

    assert_eq!(run.snapshot.status, Status::Ok);
    let reset_cards = run.snapshot.reset_cards.as_ref().expect("an answered list");
    assert_eq!(reset_cards.count, 0, "spent history is not a card");
    assert_eq!(reset_cards.cards.as_ref().map(Vec::len), Some(0));
}

// ZAI-27
#[test]
fn a_failed_reset_list_is_an_ok_refresh_with_no_cards() {
    for response in [
        HttpResponse::new(500, b"internal error".to_vec()),
        HttpResponse::new(404, b"not found".to_vec()),
    ] {
        let run = run_with_reset(Ok(response));

        assert_eq!(run.snapshot.status, Status::Ok, "the quota answer stands");
        assert!(run.snapshot.error.is_none());
        assert!(
            run.snapshot.reset_cards.is_none(),
            "a failed detail is unknown, not zero"
        );
        assert_eq!(
            run.requests().len(),
            3,
            "a failed reset list does not stop the account report"
        );
    }

    // A transport error is the same degradation.
    let run = run_with_reset(Err(HttpError::Transport("connection reset".to_string())));
    assert_eq!(run.snapshot.status, Status::Ok);
    assert!(run.snapshot.error.is_none());
    assert!(run.snapshot.reset_cards.is_none());
}

// ZAI-28
#[test]
fn a_reset_body_that_does_not_describe_a_list_is_unknown() {
    for body in [
        "not json at all",
        r#"{"code":200,"success":false,"data":{"fiveHourResets":[],"weekResets":[]}}"#,
        r#"{"code":500,"success":true,"data":{"fiveHourResets":[],"weekResets":[]}}"#,
        r#"{"code":200,"success":true,"data":null}"#,
        r#"{"code":200,"success":true}"#,
        r#"{"code":200,"success":true,"data":{"targetType":"PERSONAL"}}"#,
        r#"{"code":200,"success":true,"data":{"fiveHourResets":null}}"#,
        r#"{"code":200,"success":true,"data":{"weekResets":{}}}"#,
    ] {
        let run = run_with_reset_body(body);

        assert_eq!(run.snapshot.status, Status::Ok, "{body}");
        assert!(run.snapshot.error.is_none(), "{body}");
        assert!(run.snapshot.reset_cards.is_none(), "{body}");
        assert_eq!(
            run.requests().len(),
            3,
            "{body}: an unusable answer is not a reason to skip the report"
        );
    }
}

// ZAI-29
#[test]
fn a_card_with_an_unreadable_expiry_is_dropped_but_still_counted() {
    let run = run_with_reset_body(
        r#"{"code":200,"success":true,"data":{
            "fiveHourResets":[
                {"grantType":"DIRECT","expireTime":"2026-11-15 21:53:38","available":true},
                {"grantType":"DIRECT","expireTime":"soon","available":true}
            ],
            "weekResets":[
                {"grantType":"GLOBAL","expireTime":"2026-12-22 23:59:59","available":true},
                {"grantType":"GLOBAL","expireTime":null,"available":true}
            ]
        }}"#,
    );

    assert_eq!(run.snapshot.status, Status::Ok);
    let reset_cards = run.snapshot.reset_cards.as_ref().expect("an answered list");
    assert_eq!(
        reset_cards.count, 4,
        "the provider said four are available; the dates are detail"
    );
    let cards = reset_cards.cards.as_ref().expect("cards");
    assert_eq!(cards.len(), 2, "only the dated cards survive");
    assert!(cards.iter().all(|card| card.expires_at.is_some()));
    assert!(cards.iter().any(|card| {
        card.expires_at
            .is_some_and(|at| at.to_string().starts_with("2026-11-15T13:53:38"))
    }));
    assert!(cards.iter().any(|card| {
        card.expires_at
            .is_some_and(|at| at.to_string().starts_with("2026-12-22T15:59:59"))
    }));
}

// ZAI-30
#[test]
fn the_reset_request_carries_the_bare_key_and_a_quorgi_user_agent() {
    let run = run_with_reset_body(r#"{"data":{"fiveHourResets":[],"weekResets":[]}}"#);
    let requests = run.requests();

    assert_eq!(requests.len(), 3);
    let request = &requests[1];
    assert_eq!(
        request.url,
        "https://api.z.ai/api/biz/customer-package-reset/list?targetType=PERSONAL"
    );
    assert_eq!(
        request.header_value("Authorization"),
        Some("redacted-zai-key"),
        "the reset list takes the same bare key"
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

// ZAI-31
#[test]
fn a_failed_quota_call_never_asks_for_reset_cards_or_the_account_report() {
    for scenario in ["zai-401", "zai-429", "zai-500", "zai-body-401"] {
        let run = run(scenario);
        let requests = run.requests();

        assert_eq!(requests.len(), 1, "{scenario}");
        assert!(
            requests
                .iter()
                .all(|request| !request.url.contains("customer-package-reset")
                    && !request.url.contains("query-customer-account-report")),
            "{scenario}: {:?}",
            requests
                .iter()
                .map(|request| &request.url)
                .collect::<Vec<_>>()
        );
        assert!(run.snapshot.reset_cards.is_none(), "{scenario}");
        assert!(run.snapshot.balances.is_empty(), "{scenario}");
    }
}

// ZAI-32
#[test]
fn the_account_report_becomes_one_balance_on_the_domestic_host() {
    let run = run_balance_on("zai-balance-non-zero", "https://open.bigmodel.cn");
    let snapshot = &run.snapshot;

    assert_eq!(snapshot.status, Status::Ok);
    assert!(snapshot.error.is_none());
    assert_eq!(
        snapshot.balances,
        vec![Balance {
            value: 12.25,
            unit: Unit::Usd {
                currency: "CNY".to_string(),
            },
        }],
        "availableBalance wins over balance, and the domestic host bills in yuan"
    );
    assert_eq!(run.requests().len(), 3);
}

// ZAI-33
#[test]
fn the_balance_currency_follows_the_host() {
    for (base, currency) in [
        ("https://api.z.ai", "USD"),
        ("https://gateway.example.com/zai", "USD"),
    ] {
        let run = run_balance_on("zai-balance-non-zero", base);

        assert_eq!(
            run.snapshot.balances,
            vec![Balance {
                value: 12.25,
                unit: Unit::Usd {
                    currency: currency.to_string(),
                },
            }],
            "{base}"
        );
    }

    // The default base is the international host, so "not said" is dollars.
    let default = run("zai-balance-non-zero");
    assert_eq!(
        default.snapshot.balances[0].unit,
        Unit::Usd {
            currency: "USD".to_string(),
        },
        "an account with no base_url is on api.z.ai"
    );
}

// ZAI-34
#[test]
fn a_zero_balance_is_a_balance() {
    let scenario = Scenario::load("zai-ok");
    let account = account_with_base(&scenario, "https://open.bigmodel.cn");
    let replay = Replay::new(vec![
        Ok(HttpResponse::new(200, recorded_body())),
        Ok(HttpResponse::new(200, recorded_reset_body())),
        Ok(HttpResponse::new(200, recorded_balance_body())),
    ]);
    let snapshot = merged(&account, &replay, now());

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(
        snapshot.balances,
        vec![Balance {
            value: 0.0,
            unit: Unit::Usd {
                currency: "CNY".to_string(),
            },
        }],
        "0E-9 is a zero the provider stated, not an absent figure"
    );
}

// ZAI-35
#[test]
fn an_absent_available_balance_falls_back_to_balance() {
    let run = run("zai-balance-fallback");
    assert_eq!(
        run.snapshot.balances,
        vec![Balance {
            value: 7.25,
            unit: Unit::Usd {
                currency: "USD".to_string(),
            },
        }],
        "availableBalance is null, so balance answers"
    );

    // A field that is not a number is an absent field, not a zero.
    let unreadable = run_with_balance_body(
        r#"{"code":200,"success":true,"data":{"availableBalance":"n/a","balance":3.5}}"#,
    );
    assert_eq!(
        unreadable.snapshot.balances[0].value, 3.5,
        "the fallback field still answers"
    );

    // Neither field usable: no balance at all.
    let neither = run_with_balance_body(
        r#"{"code":200,"success":true,"data":{"availableBalance":null,"balance":"n/a"}}"#,
    );
    assert!(neither.snapshot.balances.is_empty(), "nothing to report");
}

// ZAI-36
#[test]
fn a_failed_account_report_leaves_the_refresh_ok_with_no_balance() {
    for scenario in [
        "zai-balance-null-data",
        "zai-balance-refused",
        "zai-balance-malformed",
    ] {
        let run = run(scenario);

        assert_eq!(run.snapshot.status, Status::Ok, "{scenario}");
        assert!(run.snapshot.error.is_none(), "{scenario}");
        assert!(
            run.snapshot.balances.is_empty(),
            "{scenario}: no answer is not zero"
        );
        assert_eq!(run.requests().len(), 3, "{scenario}");
    }

    for response in [
        HttpResponse::new(500, b"internal error".to_vec()),
        HttpResponse::new(404, b"not found".to_vec()),
    ] {
        let run = run_with_balance(Ok(response));

        assert_eq!(run.snapshot.status, Status::Ok, "the quota answer stands");
        assert!(run.snapshot.error.is_none());
        assert!(run.snapshot.balances.is_empty());
    }

    // A transport error is the same degradation.
    let run = run_with_balance(Err(HttpError::Transport("connection reset".to_string())));
    assert_eq!(run.snapshot.status, Status::Ok);
    assert!(run.snapshot.error.is_none());
    assert!(run.snapshot.balances.is_empty());

    // An envelope that did not answer, and a body that has no data in it at all.
    for body in [
        r#"{"code":401,"success":false,"msg":"token expired or incorrect"}"#,
        r#"{"code":500,"success":true,"data":{"availableBalance":1}}"#,
        r#"{"code":200,"success":true}"#,
    ] {
        let run = run_with_balance_body(body);

        assert_eq!(run.snapshot.status, Status::Ok, "{body}");
        assert!(run.snapshot.error.is_none(), "{body}");
        assert!(run.snapshot.balances.is_empty(), "{body}");
    }
}

// ZAI-37
#[test]
fn the_balance_request_carries_the_bare_key_and_a_quorgi_user_agent() {
    let run = run("zai-balance-non-zero");
    let requests = run.requests();

    assert_eq!(requests.len(), 3);
    let request = &requests[2];
    assert_eq!(
        request.url,
        "https://api.z.ai/api/biz/account/query-customer-account-report"
    );
    assert_eq!(
        request.header_value("Authorization"),
        Some("redacted-zai-key"),
        "the account report takes the same bare key"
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

// The adapter's own defaults, observed through the registry-facing helper.
#[test]
fn the_registered_limits_are_the_adapter_defaults() {
    let defaults = quorgi_providers::limits(zai::ID, None).expect("registered");

    assert_eq!(defaults.min_interval_secs, 60);
    assert_eq!(defaults.ttl_secs, 300);
}
