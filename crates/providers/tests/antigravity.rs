//! The Antigravity adapter, in both modes, exercised through the same refresh path the
//! CLI uses.
//!
//! `tests/fixtures/recorded/antigravity-2026-12-02/` holds bodies captured from this
//! machine: `command-quota.json`, what the CLI itself printed for `/quota`, and
//! `quota.json`, the same account's answer from the internal service the panel is built
//! from. Fractions and instants were replaced with one nominal set before committing, so
//! the two bodies still have to agree on four windows without either of them carrying an
//! account's live state. `licenses.json` names the plan. Every other body here is written
//! in the case.
//!
//! Each case composes a refresh the way the CLI does: the credential is already
//! resolved, the adapter makes its calls and normalises what came back, and the
//! coordinator's merge is reproduced with [`Snapshot::observed`] / [`Snapshot::failed`],
//! so the assertions read the stored answer rather than a half-built one.

// The shared replay harness serves every adapter's cases; this file uses part of it.
#[allow(dead_code)]
mod support;

use std::fs;

use jiff::Timestamp;
use quorgi_core::credential::ResolvedCredential;
use quorgi_core::domain::{
    Account, AccountId, CredentialKind, CredentialRef, Failure, Observation, ProviderId, Snapshot,
    Status,
};
use quorgi_core::redact::TOKEN_PLACEHOLDER;
use quorgi_providers::FetchContext;
use quorgi_providers::antigravity;
use quorgi_providers::command::{CommandError, Output};
use quorgi_providers::http::{HttpClient, HttpError, HttpMethod, HttpResponse};
use support::{Replay, Stub};

const RECORDED: &str = "recorded/antigravity-2026-12-02";

/// An OAuth token this test invented. The capture's refusals do not echo a token, so
/// the redaction case puts this where a body would echo what was sent.
const TOKEN: &str = "antigravity-test-oauth-token";

/// Synthetic: the wire answer, with the Gemini five-hour window at a quarter left.
const QUARTER_LEFT: &str = r#"{
    "groups": [
        {"displayName":"Gemini Models","buckets":[
            {"bucketId":"gemini-5h","displayName":"Five Hour Limit Remaining","window":"5h","remainingFraction":0.25,"resetTime":"2026-11-20T04:00:00Z"}
        ]}
    ]
}"#;

/// Synthetic: a span label this build does not know, and a bucket with no reset.
const UNKNOWN_SPAN: &str = r#"{
    "groups": [
        {"displayName":"Gemini Models","buckets":[
            {"bucketId":"gemini-monthly","displayName":"Monthly Limit Remaining","window":"monthly","remainingFraction":"0.5"}
        ]}
    ]
}"#;

/// Synthetic: two buckets keyed the same way, which only a body written here produces.
const SAME_KEY_TWICE: &str = r#"{
    "groups": [
        {"displayName":"Gemini Models","buckets":[
            {"bucketId":"x","window":"5h","remainingFraction":1},
            {"bucketId":"x","window":"weekly","remainingFraction":1}
        ]}
    ]
}"#;

/// Synthetic: a report with no groups, which is an account that reports nothing.
const EMPTY_REPORT: &str = r#"{"groups":[]}"#;

/// Synthetic: an exhausted third-party five-hour bucket. The body is proto3 JSON, so a
/// `remainingFraction` of zero is absent rather than `0.0` — the shape the service sent
/// on 2026-11-26 while the CLI's panel drew that bucket as `0%`.
const EXHAUSTED: &str = r#"{
    "groups": [
        {"displayName":"Claude and GPT models","buckets":[
            {"bucketId":"3p-weekly","displayName":"Weekly Limit Remaining","window":"weekly","remainingFraction":0.5,"resetTime":"2026-11-21T00:00:00Z"},
            {"bucketId":"3p-5h","displayName":"Five Hour Limit Remaining","window":"5h","resetTime":"2026-11-20T09:00:00Z"}
        ]}
    ]
}"#;

/// Synthetic: what a signed-out CLI prints. It still exits 0.
const SIGNED_OUT: &str = r#"{"conversation_id":"","status":"ERROR","response":"","error":"authentication failed or timed out","num_turns":0}"#;

fn now() -> Timestamp {
    "2026-11-20T00:00:00Z".parse().expect("timestamp")
}

fn recorded(file: &str) -> Vec<u8> {
    fs::read(support::fixture(RECORDED, file)).expect("the recorded body")
}

fn recorded_quota() -> Result<HttpResponse, HttpError> {
    Ok(HttpResponse::new(200, recorded("quota.json")))
}

fn recorded_plan() -> Result<HttpResponse, HttpError> {
    Ok(HttpResponse::new(200, recorded("licenses.json")))
}

fn recorded_report() -> Stub {
    Stub::printing(recorded("command-quota.json"))
}

/// An Antigravity account: `UNSET` mode is CLI mode, and the optional host is the one
/// API mode asks.
const UNSET: Option<&str> = None;

fn account(mode: Option<&str>, base: Option<&str>) -> Account {
    let mut account = Account {
        id: AccountId::new("antigravity"),
        provider: ProviderId::new("antigravity"),
        label: "antigravity".to_string(),
        credential: CredentialRef {
            kind: CredentialKind::Keychain,
            name: Some("gemini/antigravity".to_string()),
        },
        options: toml_edit::Table::new(),
        enabled: true,
    };

    if let Some(mode) = mode {
        account
            .options
            .insert("mode", toml_edit::value(mode.to_string()));
    }
    if let Some(base) = base {
        account
            .options
            .insert("base_url", toml_edit::value(base.to_string()));
    }

    account
}

fn with_token() -> ResolvedCredential {
    ResolvedCredential {
        access_token: Some(TOKEN.to_string()),
        account_id: None,
        expires_at: None,
    }
}

fn without_token() -> ResolvedCredential {
    ResolvedCredential {
        access_token: None,
        account_id: None,
        expires_at: None,
    }
}

fn attempt(
    account: &Account,
    http: &dyn HttpClient,
    runner: &dyn quorgi_providers::command::Runner,
    credential: &ResolvedCredential,
) -> Result<Observation, Failure> {
    antigravity::fetch_with(
        account,
        &FetchContext {
            http,
            now: now(),
            credential,
        },
        runner,
    )
}

/// The snapshot the coordinator would store for one attempt.
fn merged(
    account: &Account,
    http: &dyn HttpClient,
    runner: &dyn quorgi_providers::command::Runner,
    credential: &ResolvedCredential,
) -> Snapshot {
    let previous = Snapshot::unrefreshed(account);
    match attempt(account, http, runner, credential) {
        Ok(observation) => Snapshot::observed(account, now(), observation),
        Err(failure) => Snapshot::failed(&previous, failure),
    }
}

/// One HTTP-mode refresh against the two calls that mode makes: quota, then licenses.
fn http_refresh(
    quota: Result<HttpResponse, HttpError>,
    plan: Result<HttpResponse, HttpError>,
) -> (Snapshot, Replay) {
    let replay = Replay::new(vec![quota, plan]);
    let stub = Stub::new(Vec::new());
    let snapshot = merged(&account(Some("api"), None), &replay, &stub, &with_token());
    (snapshot, replay)
}

/// One command-mode refresh: the CLI's report, and no wire call when no token is named.
fn command_refresh(report: Stub) -> (Snapshot, Stub) {
    let replay = Replay::new(Vec::new());
    let snapshot = merged(&account(UNSET, None), &replay, &report, &without_token());
    (snapshot, report)
}

/// The wire capture, which every HTTP-mode happy case starts from.
fn captured() -> (Snapshot, Replay) {
    let (snapshot, replay) = http_refresh(recorded_quota(), recorded_plan());
    assert_eq!(snapshot.status, Status::Ok, "{:?}", snapshot.error);
    (snapshot, replay)
}

/// One HTTP-mode refresh whose quota call refuses, with no license answer queued behind.
fn refused(status: u16, body: impl Into<Vec<u8>>) -> Snapshot {
    let replay = Replay::new(vec![Ok(HttpResponse::new(status, body))]);
    let stub = Stub::new(Vec::new());
    merged(&account(Some("api"), None), &replay, &stub, &with_token())
}

fn error_message(snapshot: &Snapshot) -> &str {
    &snapshot.error.as_ref().expect("an error").message
}

fn ids(snapshot: &Snapshot) -> Vec<&str> {
    snapshot
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect()
}

/// One window by its provider id: the report's order is normalised, so a case reads the
/// window it means instead of counting positions.
fn window<'a>(snapshot: &'a Snapshot, id: &str) -> &'a quorgi_core::domain::Window {
    snapshot
        .windows
        .iter()
        .find(|window| window.id == id)
        .unwrap_or_else(|| panic!("no window \"{id}\" in {:?}", ids(snapshot)))
}

// ANT-01
#[test]
fn the_recorded_capture_becomes_four_windows_and_a_plan() {
    let (snapshot, replay) = captured();

    assert_eq!(snapshot.plan.as_deref(), Some("Google AI Pro"));
    assert!(
        snapshot.balances.is_empty(),
        "a plan holds no prepaid money"
    );
    assert!(!snapshot.unlimited);
    assert_eq!(
        snapshot.source_time, None,
        "the body states reset moments, not when it was observed"
    );

    assert_eq!(
        ids(&snapshot),
        ["gemini-5h", "gemini-weekly", "3p-5h", "3p-weekly"],
        "each family shortest first, the families in the provider's order"
    );

    let names: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["Gemini · 5h", "Gemini · 7d", "3P · 5h", "3P · 7d"],
        "the family from the id prefix, the span from the label"
    );

    let requests = replay.requests();
    assert_eq!(requests.len(), 2, "quota, then licenses");
    assert_eq!(requests[0].method, HttpMethod::Post);
    assert_eq!(
        requests[0].url,
        "https://daily-cloudcode-pa.googleapis.com/v1internal:retrieveUserQuotaSummary"
    );
    assert_eq!(
        requests[0].body.as_deref(),
        Some(br#"{"project":"aicode-consumers"}"#.as_slice())
    );
    assert_eq!(
        requests[0].header_value("Authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert!(
        requests[0]
            .header_value("User-Agent")
            .is_some_and(|value| value.starts_with("quorgi/")),
        "API mode names this client, never the CLI: {:?}",
        requests[0].header_value("User-Agent")
    );
    assert_eq!(requests[1].method, HttpMethod::Get);
    assert_eq!(
        requests[1].url,
        "https://aicode.googleapis.com/v1alpha:fetchLicenses"
    );
}

// ANT-02
#[test]
fn a_fraction_becomes_percentages_and_nothing_else() {
    let (snapshot, _) = captured();

    let weekly = window(&snapshot, "gemini-weekly");
    assert_eq!(weekly.duration_secs, Some(604_800));
    assert!(
        (weekly.remaining_percent.expect("a remaining percentage") - 92.0).abs() < 0.000_1,
        "{:?}",
        weekly.remaining_percent
    );
    assert!(
        (weekly.used_percent.expect("a used percentage") - 8.0).abs() < 0.000_1,
        "{:?}",
        weekly.used_percent
    );
    assert_eq!(
        weekly.resets_at,
        Some("2026-11-26T12:00:00Z".parse().expect("timestamp"))
    );
    assert_eq!(weekly.used, None, "a fraction is not a used count");
    assert_eq!(weekly.limit, None);
    assert_eq!(weekly.remaining, None);

    let five_hour = window(&snapshot, "gemini-5h");
    assert_eq!(five_hour.duration_secs, Some(18_000));
    assert_eq!(
        five_hour.resets_at,
        Some("2026-11-20T04:00:00Z".parse().expect("timestamp"))
    );

    // The third-party five-hour bucket states no reset; the Gemini clock is not copied
    // onto it.
    let third_party_five_hour = window(&snapshot, "3p-5h");
    assert_eq!(third_party_five_hour.resets_at, None);
    assert_eq!(third_party_five_hour.remaining_percent, Some(100.0));
}

// ANT-03
#[test]
fn the_cli_report_is_the_same_four_windows() {
    let (snapshot, stub) = command_refresh(recorded_report());

    assert_eq!(snapshot.status, Status::Ok, "{:?}", snapshot.error);
    assert_eq!(
        snapshot.plan, None,
        "no credential is named, so there is no tier to name"
    );
    assert_eq!(
        ids(&snapshot),
        ["gemini-5h", "gemini-weekly", "3p-5h", "3p-weekly"]
    );

    // The report's own keys, not the wire's: the same facts, one normalisation.
    let weekly = window(&snapshot, "gemini-weekly");
    assert!(
        (weekly.remaining_percent.expect("a remaining percentage") - 92.0).abs() < 0.000_1,
        "{:?}",
        weekly.remaining_percent
    );
    assert_eq!(
        weekly.resets_at,
        Some("2026-11-26T12:00:00Z".parse().expect("timestamp"))
    );
    // The CLI says 1970 for a bucket with no reset; that is an absence, not a clock.
    let third_party_five_hour = window(&snapshot, "3p-5h");
    assert_eq!(third_party_five_hour.resets_at, None);
    assert_eq!(third_party_five_hour.duration_secs, Some(18_000));

    let invocation = &stub.invocations()[0];
    assert_eq!(invocation.program, "agy");
    assert_eq!(
        invocation.args,
        [
            "-p",
            "/quota",
            "--output-format",
            "json",
            "--log-file",
            "/dev/null"
        ]
    );
    assert_eq!(
        invocation.timeout.as_secs(),
        45,
        "a refresh must not inherit the CLI's minute-long login wait"
    );
    assert!(
        invocation
            .env
            .iter()
            .any(|(name, value)| name == "AGY_CLI_DISABLE_AUTO_UPDATE" && value == "true"),
        "{:?}",
        invocation.env
    );
}

// ANT-04
#[test]
fn a_command_account_with_a_token_still_gets_the_plan() {
    let replay = Replay::new(vec![recorded_plan()]);
    let stub = recorded_report();
    let snapshot = merged(&account(UNSET, None), &replay, &stub, &with_token());

    assert_eq!(snapshot.status, Status::Ok, "{:?}", snapshot.error);
    assert_eq!(snapshot.plan.as_deref(), Some("Google AI Pro"));
    assert_eq!(
        replay.requests().len(),
        1,
        "the label is the only wire call this mode makes"
    );
}

// ANT-05
#[test]
fn a_signed_out_cli_is_unauthenticated_even_though_it_exited_zero() {
    let (snapshot, _) = command_refresh(Stub::printing(SIGNED_OUT));

    assert_eq!(snapshot.status, Status::Unauthenticated);
    let message = error_message(&snapshot);
    assert!(message.contains("not signed in"), "{message}");
    assert!(message.contains("authentication failed"), "{message}");
    assert!(snapshot.windows.is_empty(), "a failure keeps no numbers");
}

// ANT-06
#[test]
fn a_cli_that_never_started_is_misconfigured() {
    let stub = Stub::failing(CommandError::Missing(
        "No such file or directory".to_string(),
    ));
    let (snapshot, _) = command_refresh(stub);

    assert_eq!(snapshot.status, Status::Misconfigured);
    assert!(error_message(&snapshot).contains("options.binary"));
}

// ANT-07
#[test]
fn a_cli_that_outlives_its_deadline_is_unavailable() {
    let (snapshot, _) = command_refresh(Stub::failing(CommandError::Timeout));

    assert_eq!(snapshot.status, Status::Unavailable);
    assert!(error_message(&snapshot).contains("45 seconds"));
}

// ANT-08
#[test]
fn a_cli_that_exits_non_zero_is_unavailable_and_quotes_itself() {
    let stub = Stub::new(vec![Ok(Output {
        status: Some(2),
        stdout: Vec::new(),
        stderr: b"cannot read the account".to_vec(),
    })]);
    let (snapshot, _) = command_refresh(stub);

    assert_eq!(snapshot.status, Status::Unavailable);
    assert!(error_message(&snapshot).contains("exited with 2"));
    assert!(error_message(&snapshot).contains("cannot read the account"));
}

// ANT-09
#[test]
fn a_report_that_is_not_a_report_is_unavailable() {
    for stdout in [br#"not json"#.to_vec(), br#"{"status":"SUCCESS"}"#.to_vec()] {
        let (snapshot, _) = command_refresh(Stub::printing(stdout.clone()));
        assert_eq!(
            snapshot.status,
            Status::Unavailable,
            "{}",
            String::from_utf8_lossy(&stdout)
        );
    }
}

// ANT-10
#[test]
fn http_mode_needs_a_credential_and_naming_none_makes_no_request() {
    let replay = Replay::new(Vec::new());
    let stub = Stub::new(Vec::new());
    let failure = attempt(
        &account(Some("api"), None),
        &replay,
        &stub,
        &without_token(),
    )
    .expect_err("no credential");

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(failure.message.contains("gemini/antigravity"));
    assert!(replay.requests().is_empty());
}

// ANT-11
#[test]
fn a_refused_token_is_unauthenticated_and_quotes_the_service() {
    for body in [
        r#"{"error":{"message":"Request had invalid authentication credentials."}}"#,
        "",
    ] {
        let snapshot = refused(401, body);

        assert_eq!(snapshot.status, Status::Unauthenticated);
        assert!(error_message(&snapshot).contains("HTTP 401"));
        assert!(snapshot.windows.is_empty(), "a failure keeps no numbers");
    }
}

// ANT-12
#[test]
fn the_service_message_is_carried_but_never_the_token() {
    let body = format!(r#"{{"error":{{"message":"token {TOKEN} was rejected"}}}}"#);
    let snapshot = refused(401, body);

    assert_eq!(snapshot.status, Status::Unauthenticated);
    let message = error_message(&snapshot);
    assert!(message.contains("token"), "{message}");
    assert!(!message.contains(TOKEN), "the token is redacted: {message}");
    assert!(message.contains(TOKEN_PLACEHOLDER), "{message}");
}

// ANT-13
#[test]
fn a_rate_limit_and_a_server_error_are_told_apart() {
    assert_eq!(refused(429, "slow down").status, Status::RateLimited);
    assert_eq!(refused(500, "boom").status, Status::Unavailable);
    assert_eq!(refused(403, "no license").status, Status::Unavailable);
}

// ANT-14
#[test]
fn a_body_without_groups_or_with_broken_json_is_unavailable() {
    let no_report = refused(200, r#"{"buckets":[{"remainingFraction":1}]}"#);
    assert_eq!(no_report.status, Status::Unavailable);
    assert!(error_message(&no_report).contains("quota report"));

    let broken = refused(200, "{");
    assert_eq!(broken.status, Status::Unavailable);
    assert!(error_message(&broken).contains("malformed JSON"));
}

// ANT-15
#[test]
fn a_transport_error_is_unavailable() {
    let replay = Replay::new(vec![Err(HttpError::Timeout)]);
    let stub = Stub::new(Vec::new());
    let snapshot = merged(&account(Some("api"), None), &replay, &stub, &with_token());

    assert_eq!(snapshot.status, Status::Unavailable);
    assert!(error_message(&snapshot).contains("timed out"));
}

// ANT-16
#[test]
fn a_quarter_left_is_reported_as_used_three_quarters() {
    let (snapshot, _) = http_refresh(
        Ok(HttpResponse::new(200, QUARTER_LEFT)),
        Ok(HttpResponse::new(404, "no")),
    );

    assert_eq!(snapshot.status, Status::Ok);
    let window = &snapshot.windows[0];
    assert_eq!(window.remaining_percent, Some(25.0));
    assert_eq!(window.used_percent, Some(75.0));
    assert_eq!(snapshot.plan, None, "a failed label costs the label only");
}

// ANT-17
#[test]
fn an_unknown_span_keeps_its_own_text_and_states_no_length() {
    let (snapshot, _) = http_refresh(
        Ok(HttpResponse::new(200, UNKNOWN_SPAN)),
        Ok(HttpResponse::new(404, "no")),
    );

    let window = &snapshot.windows[0];
    assert_eq!(window.id, "gemini-monthly");
    assert_eq!(window.name, "Gemini · monthly");
    assert_eq!(window.duration_secs, None);
    assert_eq!(window.resets_at, None);
    assert_eq!(
        window.remaining_percent,
        Some(50.0),
        "a string fraction is still the fraction"
    );
}

// ANT-17b
#[test]
fn a_family_reads_shortest_first_and_an_unknown_span_sorts_last() {
    /// Synthetic: one family whose weekly bucket arrives above a new three-hour one, with
    /// a span that is a calendar fact rather than a length in between.
    const ORDERED: &str = r#"{
        "groups": [
            {"displayName":"Gemini Models","buckets":[
                {"bucketId":"gemini-weekly","window":"weekly","remainingFraction":0.9},
                {"bucketId":"gemini-monthly","window":"monthly","remainingFraction":0.5},
                {"bucketId":"gemini-3h","window":"3h","remainingFraction":0.7},
                {"bucketId":"gemini-5h","window":"5h","remainingFraction":0.8}
            ]}
        ]
    }"#;

    let (snapshot, _) = http_refresh(
        Ok(HttpResponse::new(200, ORDERED)),
        Ok(HttpResponse::new(404, "no")),
    );

    assert_eq!(
        ids(&snapshot),
        ["gemini-3h", "gemini-5h", "gemini-weekly", "gemini-monthly"],
        "a numeric label states its own length; a calendar one states none and sorts last"
    );

    let names: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "Gemini · 3h",
            "Gemini · 5h",
            "Gemini · 7d",
            "Gemini · monthly"
        ],
        "a window this build cannot measure keeps the provider's own word"
    );
}

// ANT-18
#[test]
fn a_bucket_id_seen_twice_is_made_unique() {
    let (snapshot, _) = http_refresh(
        Ok(HttpResponse::new(200, SAME_KEY_TWICE)),
        Ok(HttpResponse::new(404, "no")),
    );

    assert_eq!(ids(&snapshot), ["x", "x-2"]);
}

// ANT-19
#[test]
fn an_empty_report_is_an_ok_account_with_no_windows() {
    let (snapshot, _) = http_refresh(
        Ok(HttpResponse::new(200, EMPTY_REPORT)),
        Ok(HttpResponse::new(404, "no")),
    );

    assert_eq!(snapshot.status, Status::Ok);
    assert!(snapshot.windows.is_empty());
}

// ANT-20
#[test]
fn an_absent_fraction_is_an_exhausted_window_not_a_missing_one() {
    let (snapshot, _) = http_refresh(
        Ok(HttpResponse::new(200, EXHAUSTED)),
        Ok(HttpResponse::new(404, "no")),
    );

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(
        ids(&snapshot),
        ["3p-5h", "3p-weekly"],
        "the exhausted bucket keeps its window, still shortest first"
    );

    let exhausted = window(&snapshot, "3p-5h");
    assert_eq!(exhausted.remaining_percent, Some(0.0));
    assert_eq!(exhausted.used_percent, Some(100.0));
    assert_eq!(exhausted.duration_secs, Some(18_000));
    assert_eq!(
        exhausted.resets_at,
        Some("2026-11-20T09:00:00Z".parse().expect("timestamp"))
    );
}

// ANT-21
#[test]
fn a_configured_host_replaces_the_default_one() {
    let replay = Replay::new(vec![recorded_quota(), recorded_plan()]);
    let stub = Stub::new(Vec::new());
    let snapshot = merged(
        &account(Some("api"), Some("https://example.test/")),
        &replay,
        &stub,
        &with_token(),
    );

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(
        replay.requests()[0].url,
        "https://example.test/v1internal:retrieveUserQuotaSummary"
    );
}
