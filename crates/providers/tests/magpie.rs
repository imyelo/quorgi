//! magpie adapter behaviour against the one real capture, plus bodies written here.
//!
//! This is the only provider whose fixtures are recorded rather than designed: the
//! service runs on this machine, so `tests/fixtures/recorded/magpie-2026-11-14/` holds
//! a scrubbed copy of one real answer, and the cases below assert against it. Shapes
//! the capture does not contain — an unknown unit, a malformed window, a stopped
//! service, a gateway refusing the request — are written into the case instead of into
//! a synthetic fixture directory, because a directory that says `synthetic = false`
//! must not also hold invented bodies.
//!
//! Each case composes a refresh the way the CLI does: core resolves the credential,
//! the adapter fetches and normalises, and the coordinator's merge is reproduced with
//! [`Snapshot::observed`] / [`Snapshot::failed`], so the assertions read the stored
//! answer rather than a half-built one.
//!
//! # Live smoke — done
//!
//! The capture in `tests/fixtures/recorded/magpie-2026-11-14/` is the live smoke: one
//! `GET http://127.0.0.1:3425/v1/magpie/quotas` on 2026-11-14 answered 200 with five
//! upstreams and no credential. What it confirmed beyond the ticket: `resetsAt` is
//! RFC 3339 with an offset **or** `Z` (opencode-go sends `Z`), one window carries no
//! `resetsAt` at all, a plan entry may omit `plan` rather than send `null`, and a
//! balance string may hold two currencies or a negative amount. What it still cannot
//! confirm: the scheme a non-loopback gateway expects for the key named `magpie`, and
//! what the service answers when it is up but its upstreams are failing.

// The shared replay harness serves every adapter's cases; this file uses part of it.
#[allow(dead_code)]
mod support;

use std::fs;
use std::path::Path;

use jiff::Timestamp;
use quorgi_core::credential::{self, ResolvedCredential};
use quorgi_core::domain::{
    Account, AccountId, Amount, Balance, CredentialKind, CredentialRef, Failure, Observation,
    ProviderId, Snapshot, Status, Unit, WindowKind,
};
use quorgi_core::store::SnapshotStore;
use quorgi_providers::FetchContext;
use quorgi_providers::http::{HttpClient, HttpError, HttpResponse};
use quorgi_providers::magpie;
use support::Replay;

const RECORDED: &str = "recorded/magpie-2026-11-14";
/// A secrets store that never exists: every magpie account here takes no credential.
const NO_SECRETS: &str = "/nonexistent/quorgi-test-secrets.toml";

/// The upstreams the capture holds, in its own order.
const CAPTURED: &[&str] = &[
    "minimax-cn/plan",
    "zai/plan",
    "opencode-go/plan",
    "deepseek/balance",
    "relay-sample/balance",
];

fn now() -> Timestamp {
    "2026-11-14T00:00:00Z".parse().expect("timestamp")
}

fn at(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

fn recorded_body() -> Vec<u8> {
    fs::read(support::fixture(RECORDED, "quotas.json")).expect("the recorded body")
}

/// A magpie account, named after the upstream it represents.
fn account(upstream: Option<&str>) -> Account {
    let mut account = Account {
        id: AccountId::new("magpie-zai"),
        provider: ProviderId::new("magpie"),
        label: "magpie / zai".to_string(),
        credential: CredentialRef {
            kind: CredentialKind::None,
            name: None,
        },
        options: toml_edit::Table::new(),
        enabled: true,
    };

    if let Some(upstream) = upstream {
        account
            .options
            .insert("upstream", toml_edit::value(upstream.to_string()));
    }

    account
}

fn attempt(account: &Account, http: &dyn HttpClient) -> Result<Observation, Failure> {
    let credential = credential::resolve(&account.credential, Path::new(NO_SECRETS), now())
        .expect("a none credential resolves");

    magpie::fetch(
        account,
        &FetchContext {
            http,
            now: now(),
            credential: &credential,
        },
    )
}

/// The snapshot the coordinator would store for one attempt.
fn merged(account: &Account, http: &dyn HttpClient) -> Snapshot {
    let previous = Snapshot::unrefreshed(account);
    match attempt(account, http) {
        Ok(observation) => Snapshot::observed(account, now(), observation),
        Err(failure) => Snapshot::failed(&previous, failure),
    }
}

/// One refresh of the recorded capture, plus the requests it made.
fn run(upstream: Option<&str>) -> (Snapshot, Replay) {
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, recorded_body()))]);
    let account = account(upstream);
    let snapshot = merged(&account, &replay);
    (snapshot, replay)
}

/// One refresh whose single answer is a body written in the case.
fn run_body(upstream: &str, body: impl Into<Vec<u8>>) -> (Snapshot, Replay) {
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, body))]);
    let account = account(Some(upstream));
    let snapshot = merged(&account, &replay);
    (snapshot, replay)
}

fn error_message(snapshot: &Snapshot) -> &str {
    &snapshot.error.as_ref().expect("an error").message
}

/// The recorded observation of one upstream, which every happy case starts from.
fn captured(upstream: &str) -> (Snapshot, Replay) {
    let (snapshot, replay) = run(Some(upstream));
    assert_eq!(
        snapshot.status,
        Status::Ok,
        "{upstream} must normalise: {:?}",
        snapshot.error
    );
    (snapshot, replay)
}

// MAG-01
#[test]
fn the_fixture_says_it_is_a_real_capture() {
    let meta = fs::read_to_string(support::fixture(RECORDED, "meta.toml")).expect("meta");

    assert!(meta.contains("synthetic = false"), "{meta}");
    assert!(meta.contains("recorded = true"), "{meta}");
    assert!(meta.contains("recorded_on = "), "{meta}");
    assert!(meta.contains("http_status = 200"), "{meta}");
    assert!(
        meta.contains("redaction = "),
        "the scrub is recorded: {meta}"
    );
}

// MAG-02
#[test]
fn the_capture_holds_plans_with_windows_and_balances() {
    let value: serde_json::Value =
        serde_json::from_slice(&recorded_body()).expect("the capture is JSON");
    let entries = value
        .get("data")
        .and_then(serde_json::Value::as_array)
        .expect("a list of upstreams");

    assert_eq!(
        value.get("object").and_then(serde_json::Value::as_str),
        Some("list"),
        "the service tags its own list"
    );
    assert_eq!(entries.len(), CAPTURED.len());

    let mut plans = 0;
    let mut balances = 0;
    for entry in entries {
        let kind = entry
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .expect("every entry names its kind");
        let windows = entry
            .get("windows")
            .and_then(serde_json::Value::as_array)
            .expect("every entry carries a window list");

        match kind {
            "plan" => {
                plans += 1;
                assert!(!windows.is_empty(), "a plan entry has windows");
                for window in windows {
                    assert!(
                        window
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .is_some(),
                        "a window carries a name"
                    );
                    for count in ["used", "remaining"] {
                        assert!(
                            window
                                .get(count)
                                .and_then(serde_json::Value::as_i64)
                                .is_some(),
                            "a window carries {count}"
                        );
                    }
                }
            }
            "balance" => {
                balances += 1;
                assert!(windows.is_empty(), "a balance entry has no windows");
                assert!(
                    entry
                        .get("balance")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|balance| !balance.is_empty()),
                    "a balance entry carries its money as a string"
                );
            }
            other => panic!("unknown kind {other}"),
        }
    }

    assert_eq!(plans, 3);
    assert_eq!(balances, 2);
}

// MAG-03
#[test]
fn the_committed_capture_carries_no_identifier() {
    for file in ["quotas.json", "meta.toml"] {
        let text = fs::read_to_string(support::fixture(RECORDED, file))
            .unwrap_or_else(|error| panic!("reading {file}: {error}"));

        let found = emails(&text);
        assert!(found.is_empty(), "{file}: emails survived: {found:?}");

        let found = uuid_shaped(&text);
        assert!(found.is_empty(), "{file}: UUIDs survived: {found:?}");

        for prefix in ["eyJ", "Bearer ", "sk-", "ghp_", "xoxb-", "AKIA"] {
            assert!(
                !text.contains(prefix),
                "{file}: a credential-shaped string survived: {prefix}"
            );
        }

        let suspicious: Vec<&str> = long_runs(&text)
            .into_iter()
            .filter(|run| {
                !run.chars()
                    .all(|character| character.is_ascii_lowercase() || character == '_')
            })
            .collect();
        assert!(
            suspicious.is_empty(),
            "{file}: token-like values survived: {suspicious:?}"
        );
    }
}

// MAG-04
#[test]
fn every_upstream_in_the_capture_can_be_selected() {
    for upstream in CAPTURED {
        let (snapshot, replay) = captured(upstream);
        let requests = replay.requests();

        assert_eq!(
            requests.len(),
            1,
            "{upstream}: one refresh is one request, whatever is selected"
        );
        assert!(
            requests[0].url.ends_with("/v1/magpie/quotas"),
            "{}",
            requests[0].url
        );

        let has_windows = !snapshot.windows.is_empty();
        let has_balances = !snapshot.balances.is_empty();
        if upstream.ends_with("/plan") {
            assert!(has_windows, "{upstream} is a plan");
            assert!(!has_balances, "{upstream} reports no money");
        } else {
            assert!(has_balances, "{upstream} is a balance");
            assert!(!has_windows, "{upstream} reports no window");
            assert_eq!(snapshot.plan, None, "{upstream} has no plan label");
        }

        assert_eq!(snapshot.observed_at, Some(now()));
        assert!(snapshot.error.is_none(), "{upstream}");
    }
}

// MAG-05
#[test]
fn the_request_is_one_get_with_no_authorization() {
    let (_, replay) = captured("zai/plan");
    let requests = replay.requests();

    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.url, "http://127.0.0.1:3425/v1/magpie/quotas");
    assert_eq!(
        request.header_value("Authorization"),
        None,
        "a loopback call is unauthenticated: headers {:?}",
        request.headers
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

// MAG-06
#[test]
fn a_base_url_override_moves_the_endpoint_and_only_adds_the_path_once() {
    for (base, expected) in [
        (
            "http://127.0.0.1:3425",
            "http://127.0.0.1:3425/v1/magpie/quotas",
        ),
        (
            "http://127.0.0.1:3425/",
            "http://127.0.0.1:3425/v1/magpie/quotas",
        ),
        (
            "http://127.0.0.1:3425/v1/magpie/quotas",
            "http://127.0.0.1:3425/v1/magpie/quotas",
        ),
        (
            "https://gateway.example.com/magpie",
            "https://gateway.example.com/magpie/v1/magpie/quotas",
        ),
    ] {
        let mut account = account(Some("zai/plan"));
        account
            .options
            .insert("base_url", toml_edit::value(base.to_string()));

        let replay = Replay::new(vec![Ok(HttpResponse::new(200, recorded_body()))]);
        let snapshot = merged(&account, &replay);

        assert_eq!(snapshot.status, Status::Ok, "{base}");
        let requests = replay.requests();
        assert_eq!(requests.len(), 1, "{base}");
        assert_eq!(requests[0].url, expected, "{base}");
    }
}

// MAG-07
#[test]
fn a_missing_upstream_is_misconfigured_and_names_what_exists() {
    let (snapshot, replay) = run(None);
    let message = error_message(&snapshot);

    assert_eq!(snapshot.status, Status::Misconfigured);
    assert_eq!(
        replay.requests().len(),
        1,
        "the service's own answer is the only list of upstreams there is"
    );
    assert!(message.contains("options.upstream"), "{message}");
    for upstream in CAPTURED {
        assert!(
            message.contains(upstream),
            "{upstream} is missing from the advice: {message}"
        );
    }
    assert!(message.chars().count() <= 200, "{message}");
}

// MAG-08
#[test]
fn an_unmatched_or_malformed_upstream_is_misconfigured() {
    // zai and deepseek both exist, but not in this pairing: the selector has to match
    // one entry, not a provider and a kind from different ones.
    for (selector, expected) in [
        ("zai/balance", "zai/balance"),
        ("nonexistent/plan", "nonexistent/plan"),
        ("zai", "<provider>/<kind>"),
        ("zai/plan/extra", "<provider>/<kind>"),
        ("/plan", "<provider>/<kind>"),
        ("zai/", "<provider>/<kind>"),
    ] {
        let (snapshot, replay) = run(Some(selector));
        let message = error_message(&snapshot);

        assert_eq!(snapshot.status, Status::Misconfigured, "{selector}");
        assert_eq!(replay.requests().len(), 1, "{selector}");
        assert!(message.contains(expected), "{selector}: {message}");
        assert!(
            message.contains("deepseek/balance"),
            "{selector}: the available upstreams are named: {message}"
        );
        assert!(message.chars().count() <= 200, "{selector}: {message}");
    }
}

// MAG-09
#[test]
fn the_zai_plan_maps_windows_by_name_alone() {
    let (snapshot, _) = captured("zai/plan");

    assert_eq!(snapshot.windows.len(), 2);

    let five_hours = &snapshot.windows[0];
    assert_eq!(
        five_hours.id, "5-hours",
        "the id is the name slug; there is no key and no duration"
    );
    assert_eq!(
        five_hours.name, "5 hours",
        "the provider's own name is the display name"
    );
    assert_eq!(
        five_hours.duration_secs, None,
        "a duration is not read out of the words"
    );
    assert_eq!(five_hours.kind, WindowKind::Recurring);
    assert_eq!(five_hours.starts_at, None);
    assert_eq!(five_hours.expires_at, None);
    assert_eq!(
        five_hours.resets_at, None,
        "this window sends no reset, and none is invented"
    );
    assert_eq!(
        five_hours.used,
        Some(Amount {
            value: 0.0,
            unit: Unit::Unknown,
        }),
        "what the upstream counts is not named, so the unit stays unknown"
    );
    assert_eq!(
        five_hours.remaining,
        Some(Amount {
            value: 100.0,
            unit: Unit::Unknown,
        })
    );
    assert_eq!(
        five_hours.limit,
        Some(Amount {
            value: 100.0,
            unit: Unit::Unknown,
        }),
        "used plus remaining is the only bound the entry implies"
    );
    assert_eq!(five_hours.used_percent, Some(0.0));
    assert_eq!(five_hours.remaining_percent, Some(100.0));

    let seven_days = &snapshot.windows[1];
    assert_eq!(seven_days.id, "7-days");
    assert_eq!(seven_days.name, "7 days");
    assert_eq!(
        seven_days.resets_at,
        Some(at("2026-11-18T11:42:49.983Z")),
        "the offset (-08:00) is converted to UTC"
    );
    assert_eq!(seven_days.used_percent, Some(18.0));
    assert_eq!(seven_days.remaining_percent, Some(82.0));
}

// MAG-10
#[test]
fn percentages_are_derived_from_used_and_remaining() {
    let (snapshot, _) = captured("opencode-go/plan");

    // 34 of 34 + 66.
    assert_eq!(snapshot.windows[1].used_percent, Some(34.0));
    assert_eq!(snapshot.windows[1].remaining_percent, Some(66.0));

    // Nothing used and nothing left: the total is zero, so there is no share to state.
    let (empty, _) = run_body(
        "x/plan",
        r#"{"data":[{"provider":"x","kind":"plan","windows":[{"name":"zero","used":0,"remaining":0}]}]}"#,
    );
    let window = &empty.windows[0];
    assert_eq!(window.used_percent, None);
    assert_eq!(window.remaining_percent, None);
    assert_eq!(window.limit.as_ref().map(|limit| limit.value), Some(0.0));

    // One count without the other is not a total, so no percentage is derived.
    let (partial, _) = run_body(
        "x/plan",
        r#"{"data":[{"provider":"x","kind":"plan","windows":[{"name":"half","used":5},{"name":"other","remaining":5}]}]}"#,
    );
    assert_eq!(partial.windows[0].limit, None);
    assert_eq!(partial.windows[0].used_percent, None);
    assert_eq!(partial.windows[1].limit, None);
    assert_eq!(partial.windows[1].remaining_percent, None);
}

// MAG-11
#[test]
fn order_is_the_upstreams_and_no_window_is_primary() {
    let (snapshot, _) = captured("opencode-go/plan");

    let ids: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(ids, ["5-hours", "7-days", "month"], "nothing is reordered");

    assert!(
        snapshot.windows.iter().all(|window| !window.primary),
        "the adapter declines to designate one (C30); the coordinator does it"
    );
}

// MAG-12
#[test]
fn repeated_window_names_get_a_suffix() {
    let (snapshot, _) = run_body(
        "x/plan",
        r#"{"data":[{"provider":"x","kind":"plan","windows":[
            {"name":"5 hours","used":1,"remaining":99},
            {"name":"5 hours","used":2,"remaining":98}
        ]}]}"#,
    );

    let ids: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(ids, ["5-hours", "5-hours-2"]);
}

// MAG-13
#[test]
fn the_plan_and_source_time_come_from_the_selected_entry() {
    let (snapshot, _) = captured("zai/plan");

    assert_eq!(snapshot.plan.as_deref(), Some("lite"));
    assert_eq!(
        snapshot.source_time,
        Some(at("2026-11-14T09:43:52.28035Z")),
        "readAt is when magpie read the upstream, not when quorgi asked"
    );

    let (minimax, _) = captured("minimax-cn/plan");
    assert_eq!(
        minimax.plan, None,
        "this upstream omits plan entirely, and null or absent is not a label"
    );
    assert_eq!(minimax.source_time, Some(at("2026-11-14T09:43:51.021309Z")));
}

// MAG-14
#[test]
fn a_multi_currency_balance_is_one_balance_per_component() {
    let (snapshot, _) = captured("deepseek/balance");

    assert_eq!(
        snapshot.balances,
        vec![
            Balance {
                value: 17.96,
                unit: Unit::Usd {
                    currency: "CNY".to_string()
                },
            },
            Balance {
                value: 0.0,
                unit: Unit::Usd {
                    currency: "USD".to_string()
                },
            },
        ],
        "¥ is the yuan on this machine's CN upstreams, and the two parts are not merged"
    );
    assert!(snapshot.windows.is_empty());
    assert_eq!(snapshot.source_time, Some(at("2026-11-14T09:43:53.13948Z")));
}

// MAG-15
#[test]
fn a_negative_balance_keeps_its_sign() {
    let (snapshot, _) = captured("relay-sample/balance");

    assert_eq!(
        snapshot.balances,
        vec![Balance {
            value: -0.01,
            unit: Unit::Usd {
                currency: "USD".to_string()
            },
        }]
    );
}

// MAG-16
#[test]
fn unknown_units_keep_the_number_and_unreadable_components_are_dropped() {
    let (snapshot, _) = run_body(
        "x/balance",
        r#"{"data":[{"provider":"x","kind":"balance","windows":[],"balance":"123.45 · ??? · NaN · inf · 1,234.56 · ￥9.5 · CNY7 · EUR2.5 · USDT 1 · \u00a33 · -0.5"}]}"#,
    );

    assert_eq!(
        snapshot.status,
        Status::Ok,
        "one bad component must not fail the entry"
    );
    let units: Vec<&Unit> = snapshot
        .balances
        .iter()
        .map(|balance| &balance.unit)
        .collect();
    assert_eq!(
        units,
        vec![
            &Unit::Unknown,
            &Unit::Usd {
                currency: "CNY".to_string()
            },
            &Unit::Usd {
                currency: "CNY".to_string()
            },
            &Unit::Usd {
                currency: "EUR".to_string()
            },
            &Unit::Usd {
                currency: "GBP".to_string()
            },
            &Unit::Unknown,
        ],
        "a number with no unit keeps the number, a code keeps the code, and \
         '???' / NaN / inf / 1,234.56 / 'USDT 1' are dropped rather than repaired"
    );
    let values: Vec<f64> = snapshot
        .balances
        .iter()
        .map(|balance| balance.value)
        .collect();
    assert_eq!(values, [123.45, 9.5, 7.0, 2.5, 3.0, -0.5]);
}

// MAG-17
#[test]
fn a_balance_entry_with_no_money_reports_no_money() {
    for balance in ["\"balance\":\"\"", "\"balance\":null"] {
        let body =
            format!(r#"{{"data":[{{"provider":"x","kind":"balance","windows":[],{balance}}}]}}"#);
        let (snapshot, _) = run_body("x/balance", body);

        assert_eq!(snapshot.status, Status::Ok, "{balance}");
        assert!(
            snapshot.balances.is_empty(),
            "{balance}: nothing is invented"
        );
    }
}

// MAG-18
#[test]
fn extra_fields_have_no_place_in_the_model() {
    let (snapshot, _) = captured("zai/plan");
    let value = serde_json::to_value(&snapshot).expect("snapshot json");

    let entry = &value["windows"][0];
    for field in ["until", "renew", "resets", "lastServedAt", "last", "readAt"] {
        assert!(
            entry.get(field).is_none(),
            "{field} belongs to magpie, not to a window"
        );
    }
    assert!(value.get("until").is_none(), "{value:?}");
    assert!(value.get("resets").is_none(), "{value:?}");

    let window_keys: Vec<&str> = value["windows"][0]
        .as_object()
        .expect("a window object")
        .keys()
        .map(String::as_str)
        .collect();
    for key in [
        "used_percent",
        "remaining_percent",
        "resets_at",
        "duration_secs",
    ] {
        assert!(window_keys.contains(&key), "{key} is a model field");
    }
}

// MAG-19
#[test]
fn a_refused_connection_says_the_local_service_is_not_running() {
    let account = account(Some("zai/plan"));
    let replay = Replay::failing(HttpError::Transport(
        "error sending request: tcp connect error: Connection refused (os error 61)".to_string(),
    ));
    let snapshot = merged(&account, &replay);
    let message = error_message(&snapshot);

    assert_eq!(snapshot.status, Status::Unavailable);
    assert!(message.contains("not running"), "{message}");
    assert!(message.contains("127.0.0.1:3425"), "{message}");
    assert!(message.chars().count() <= 200, "{message}");
    assert_eq!(replay.requests().len(), 1);

    let timeout = Replay::failing(HttpError::Timeout);
    let timed_out = merged(&account, &timeout);
    assert_eq!(timed_out.status, Status::Unavailable);
    assert!(error_message(&timed_out).contains("did not answer in time"));
}

// MAG-20
#[test]
fn a_stopped_magpie_leaves_another_account_alone() {
    let directory = tempfile::tempdir().expect("tempdir");
    let store = SnapshotStore::new(directory.path());

    // Another provider's account answered earlier in the same command.
    let zai = Account {
        id: AccountId::new("zai-work"),
        provider: ProviderId::new("zai"),
        label: "zai-work".to_string(),
        credential: CredentialRef {
            kind: CredentialKind::None,
            name: None,
        },
        options: toml_edit::Table::new(),
        enabled: true,
    };
    let mut answered = Snapshot::unrefreshed(&zai);
    answered.status = Status::Ok;
    answered.plan = Some("pro".to_string());
    store.save(&answered).expect("the zai snapshot");

    // magpie is not running, so its own account fails.
    let magpie = account(Some("zai/plan"));
    let failed = merged(
        &magpie,
        &Replay::failing(HttpError::Transport("Connection refused".to_string())),
    );
    assert_eq!(failed.status, Status::Unavailable);
    store.save(&failed).expect("the magpie snapshot");

    let stored = store.load(&zai.id).expect("zai is still stored");
    assert_eq!(
        stored.status,
        Status::Ok,
        "one account's failure is its own"
    );
    assert_eq!(stored.plan.as_deref(), Some("pro"));
    assert_ne!(
        store.path(&zai.id),
        store.path(&magpie.id),
        "one provider, two accounts, two files"
    );
}

// MAG-21
#[test]
fn a_body_that_is_not_json_is_unavailable_without_quoting_it() {
    for body in ["<html>maintenance</html>", "", "{\"object\":\"list\""] {
        let (snapshot, replay) = run_body("zai/plan", body);
        let message = error_message(&snapshot);

        assert_eq!(snapshot.status, Status::Unavailable, "{body:?}");
        assert!(message.contains("not JSON"), "{body:?}: {message}");
        assert!(!message.contains("maintenance"), "{body:?}: {message}");
        assert_eq!(replay.requests().len(), 1);
    }
}

// MAG-22
#[test]
fn a_refusal_is_classified_by_its_status() {
    for (status, expected, marker) in [
        (401, Status::Unauthenticated, "HTTP 401"),
        (403, Status::Unauthenticated, "HTTP 403"),
        (429, Status::RateLimited, "HTTP 429"),
        (404, Status::Unavailable, "HTTP 404"),
        (500, Status::Unavailable, "HTTP 500"),
    ] {
        let replay = Replay::new(vec![Ok(HttpResponse::new(status, "upstream unavailable"))]);
        let snapshot = merged(&account(Some("zai/plan")), &replay);
        let message = error_message(&snapshot);

        assert_eq!(snapshot.status, expected, "HTTP {status}");
        assert!(message.contains(marker), "HTTP {status}: {message}");
        assert!(message.contains("upstream unavailable"), "{message}");
        assert!(message.chars().count() <= 200, "{message}");
    }

    let unauthorised = merged(
        &account(Some("zai/plan")),
        &Replay::new(vec![Ok(HttpResponse::new(401, ""))]),
    );
    assert!(
        error_message(&unauthorised).contains("sends no credential"),
        "the message says why a 401 is not something the account can fix: {}",
        error_message(&unauthorised)
    );
}

// MAG-23
#[test]
fn an_empty_list_is_misconfigured_and_a_missing_list_is_unavailable() {
    let (empty, _) = run_body("zai/plan", r#"{"object":"list","data":[]}"#);
    assert_eq!(empty.status, Status::Misconfigured);
    assert!(error_message(&empty).contains("none"), "{:?}", empty.error);

    for body in [
        r#"{"object":"list"}"#,
        r#"{"object":"list","data":null}"#,
        r#"{"object":"list","data":{}}"#,
        r#"[]"#,
    ] {
        let (snapshot, replay) = run_body("zai/plan", body);
        assert_eq!(snapshot.status, Status::Unavailable, "{body}");
        assert!(
            error_message(&snapshot).contains("without a list of upstreams"),
            "{body}: {:?}",
            snapshot.error
        );
        assert_eq!(replay.requests().len(), 1, "{body}");
    }
}

// MAG-24
#[test]
fn a_configured_credential_does_not_error_and_is_not_sent() {
    let credential = ResolvedCredential {
        access_token: Some("redacted-magpie-gateway-key".to_string()),
        account_id: None,
        expires_at: None,
    };
    let account = account(Some("zai/plan"));
    let replay = Replay::new(vec![Ok(HttpResponse::new(200, recorded_body()))]);

    let observation = magpie::fetch(
        &account,
        &FetchContext {
            http: &replay,
            now: now(),
            credential: &credential,
        },
    )
    .expect("a configured credential is not an error");

    assert_eq!(observation.windows.len(), 2);
    let requests = replay.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header_value("Authorization"),
        None,
        "no scheme is measured for the gateway key, so none is guessed"
    );
}

// MAG-25
#[test]
fn a_window_without_a_name_or_a_count_stays_honest() {
    let (snapshot, _) = run_body(
        "x/plan",
        r#"{"data":[{"provider":"x","kind":"plan","windows":[
            {"used":4,"remaining":96},
            {"name":"","used":"5","remaining":"95"},
            "not a window"
        ]}]}"#,
    );

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(snapshot.windows.len(), 2, "a malformed window costs itself");
    assert_eq!(snapshot.windows[0].id, "window", "nothing to name it by");
    assert_eq!(snapshot.windows[1].id, "window-2", "and the same again");
    assert_eq!(
        snapshot.windows[1].used,
        Some(Amount {
            value: 5.0,
            unit: Unit::Unknown,
        }),
        "a number sent as a string is a number (C26)"
    );
}

// MAG-26
#[test]
fn the_registered_limits_are_the_adapter_defaults() {
    let defaults = quorgi_providers::limits(magpie::ID, None).expect("registered");

    assert_eq!(defaults.min_interval_secs, 120);
    assert_eq!(defaults.ttl_secs, 300);
}

// --- identifier scanners ------------------------------------------------------

/// Substrings that look like an email address.
fn emails(text: &str) -> Vec<String> {
    let allowed =
        |character: char| character.is_ascii_alphanumeric() || "._%+-@".contains(character);
    let mut found = Vec::new();

    for (index, character) in text.char_indices() {
        if character != '@' {
            continue;
        }
        let mut start = index;
        for (offset, previous) in text[..index].char_indices().rev() {
            if !allowed(previous) {
                break;
            }
            start = offset;
        }
        let mut end = index + character.len_utf8();
        for (offset, next) in text[index + 1..].char_indices() {
            if !allowed(next) {
                break;
            }
            end = index + 1 + offset + next.len_utf8();
        }
        found.push(text[start..end].to_string());
    }

    found
}

/// Substrings shaped like a UUID.
fn uuid_shaped(text: &str) -> Vec<String> {
    let shape = [8, 4, 4, 4, 12];
    let mut found = Vec::new();

    for window in text.as_bytes().windows(36) {
        let hex = |byte: u8| byte.is_ascii_hexdigit();
        let mut cursor = 0;
        let mut valid = true;
        for (index, length) in shape.iter().enumerate() {
            if index > 0 {
                if window[cursor] != b'-' {
                    valid = false;
                    break;
                }
                cursor += 1;
            }
            if !window[cursor..cursor + length]
                .iter()
                .all(|byte| hex(*byte))
            {
                valid = false;
                break;
            }
            cursor += length;
        }
        if valid {
            found.push(String::from_utf8_lossy(window).into_owned());
        }
    }

    found
}

/// Runs of token-alphabet characters long enough to hide a secret.
fn long_runs(text: &str) -> Vec<&str> {
    let alphabet =
        |character: char| character.is_ascii_alphanumeric() || character == '_' || character == '-';
    let mut runs = Vec::new();
    let mut start = None;

    for (index, character) in text.char_indices() {
        match (alphabet(character), start) {
            (true, None) => start = Some(index),
            (false, Some(from)) => {
                runs.push(&text[from..index]);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(from) = start {
        runs.push(&text[from..]);
    }

    runs.into_iter().filter(|run| run.len() >= 32).collect()
}
