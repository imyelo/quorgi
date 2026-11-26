//! The Antigravity adapter, exercised through the same refresh path the CLI uses.
//!
//! `tests/fixtures/recorded/antigravity-2026-11-25/` holds the two bodies captured from
//! this machine on 2026-11-25 on a Google AI Pro account: `fetchQuotaStatus`, whose
//! summary the CLI's `/usage` panel draws, and `fetchLicenses`, which names the plan.
//! Every other body here is written in the case.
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
use quorgi_providers::http::{HttpClient, HttpError, HttpMethod, HttpResponse};
use support::Replay;

const RECORDED: &str = "recorded/antigravity-2026-11-25";

/// An OAuth token this test invented. The capture's refusals do not echo a token, so
/// the redaction case puts this where a body would echo what was sent.
const TOKEN: &str = "antigravity-test-oauth-token";

/// Synthetic: the recorded summary with the Gemini five-hour window at a quarter left.
const QUARTER_LEFT: &str = r#"{
    "quotaSummary": {
        "groups": [
            {"displayName":"Gemini Models","buckets":[
                {"bucketId":"gemini-5h","displayName":"Five Hour Limit Remaining","refreshWindowLabel":"5h","remainingFraction":0.25,"resetTime":"2026-11-26T01:26:27Z"}
            ]}
        ]
    }
}"#;

/// Synthetic: a span label this build does not know, and a bucket with no reset.
const UNKNOWN_SPAN: &str = r#"{
    "quotaSummary": {
        "groups": [
            {"displayName":"Gemini Models","buckets":[
                {"bucketId":"gemini-monthly","displayName":"Monthly Limit Remaining","refreshWindowLabel":"monthly","remainingFraction":"0.5"}
            ]}
        ]
    }
}"#;

/// Synthetic: two buckets keyed the same way, which only a body written here produces.
const SAME_KEY_TWICE: &str = r#"{
    "quotaSummary": {
        "groups": [
            {"displayName":"Gemini Models","buckets":[
                {"bucketId":"x","refreshWindowLabel":"5h","remainingFraction":1},
                {"bucketId":"x","refreshWindowLabel":"weekly","remainingFraction":1}
            ]}
        ]
    }
}"#;

/// Synthetic: a summary with no groups, which is an account that reports nothing.
const EMPTY_SUMMARY: &str = r#"{"quotaSummary":{"groups":[]}}"#;

/// Synthetic: an exhausted third-party five-hour bucket. The body is proto3 JSON, so a
/// `remainingFraction` of zero is absent rather than `0.0` — the shape the service sent
/// on 2026-11-26 while the CLI's `/usage` drew that bucket as `0%`.
const EXHAUSTED: &str = r#"{
    "quotaSummary": {
        "groups": [
            {"displayName":"Claude and GPT models","buckets":[
                {"bucketId":"3p-weekly","displayName":"Weekly Limit Remaining","refreshWindowLabel":"weekly","remainingFraction":0.5,"resetTime":"2026-12-03T06:24:34Z"},
                {"bucketId":"3p-5h","displayName":"Five Hour Limit Remaining","refreshWindowLabel":"5h","resetTime":"2026-11-26T11:24:34Z"}
            ]}
        ]
    }
}"#;

fn now() -> Timestamp {
    "2026-11-25T21:00:00Z".parse().expect("timestamp")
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

/// An Antigravity account, optionally naming its own host.
fn account(base: Option<&str>) -> Account {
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
    credential: &ResolvedCredential,
) -> Result<Observation, Failure> {
    antigravity::fetch(
        account,
        &FetchContext {
            http,
            now: now(),
            credential,
        },
    )
}

/// The snapshot the coordinator would store for one attempt with a token.
fn merged(account: &Account, http: &dyn HttpClient) -> Snapshot {
    let previous = Snapshot::unrefreshed(account);
    match attempt(account, http, &with_token()) {
        Ok(observation) => Snapshot::observed(account, now(), observation),
        Err(failure) => Snapshot::failed(&previous, failure),
    }
}

/// One refresh against the two calls the adapter makes: quota, then licenses.
fn refresh(
    quota: Result<HttpResponse, HttpError>,
    plan: Result<HttpResponse, HttpError>,
) -> (Snapshot, Replay) {
    let replay = Replay::new(vec![quota, plan]);
    let snapshot = merged(&account(None), &replay);
    (snapshot, replay)
}

/// The recorded capture, which every happy case starts from.
fn captured() -> (Snapshot, Replay) {
    let (snapshot, replay) = refresh(recorded_quota(), recorded_plan());
    assert_eq!(snapshot.status, Status::Ok, "{:?}", snapshot.error);
    (snapshot, replay)
}

/// One refresh the quota call refuses, with no license answer queued behind it.
fn refused(status: u16, body: impl Into<Vec<u8>>) -> Snapshot {
    let replay = Replay::new(vec![Ok(HttpResponse::new(status, body))]);
    merged(&account(None), &replay)
}

fn error_message(snapshot: &Snapshot) -> &str {
    &snapshot.error.as_ref().expect("an error").message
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

    let ids: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(
        ids,
        ["gemini-weekly", "gemini-5h", "3p-weekly", "3p-5h"],
        "the provider's own bucket ids, in summary order"
    );

    let names: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["Gemini · 7d", "Gemini · 5h", "3P · 7d", "3P · 5h"],
        "the family from the id prefix, the span from the label"
    );

    let requests = replay.requests();
    assert_eq!(requests.len(), 2, "quota, then licenses");
    assert_eq!(requests[0].method, HttpMethod::Get);
    assert_eq!(
        requests[0].url,
        "https://aicode.googleapis.com/v1alpha:fetchQuotaStatus"
    );
    assert_eq!(requests[0].body, None);
    assert_eq!(
        requests[0].header_value("Authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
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

    let weekly = &snapshot.windows[0];
    assert_eq!(weekly.duration_secs, Some(604_800));
    assert!(
        (weekly.remaining_percent.expect("a remaining percentage") - 98.998_33).abs() < 0.000_01,
        "{:?}",
        weekly.remaining_percent
    );
    assert!(
        (weekly.used_percent.expect("a used percentage") - 1.001_67).abs() < 0.000_01,
        "{:?}",
        weekly.used_percent
    );
    assert_eq!(
        weekly.resets_at,
        Some("2026-12-02T20:26:27Z".parse().expect("timestamp"))
    );
    assert_eq!(weekly.used, None, "a fraction is not a used count");
    assert_eq!(weekly.limit, None);
    assert_eq!(weekly.remaining, None);

    let five_hour = &snapshot.windows[1];
    assert_eq!(five_hour.duration_secs, Some(18_000));
    assert_eq!(
        five_hour.resets_at,
        Some("2026-11-26T01:26:27Z".parse().expect("timestamp"))
    );

    // The third-party buckets state no reset; the Gemini weekly clock is not copied onto
    // them.
    assert_eq!(snapshot.windows[2].resets_at, None);
    assert_eq!(snapshot.windows[3].resets_at, None);
    assert_eq!(snapshot.windows[3].remaining_percent, Some(100.0));
}

// ANT-03
#[test]
fn a_quarter_left_is_reported_as_used_three_quarters() {
    let (snapshot, _) = refresh(
        Ok(HttpResponse::new(200, QUARTER_LEFT)),
        Ok(HttpResponse::new(404, "no")),
    );

    assert_eq!(snapshot.status, Status::Ok);
    let window = &snapshot.windows[0];
    assert_eq!(window.remaining_percent, Some(25.0));
    assert_eq!(window.used_percent, Some(75.0));
    assert_eq!(snapshot.plan, None, "a failed label costs the label only");
}

// ANT-04
#[test]
fn an_unknown_span_keeps_its_own_text_and_states_no_length() {
    let (snapshot, _) = refresh(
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

// ANT-05
#[test]
fn a_bucket_id_seen_twice_is_made_unique() {
    let (snapshot, _) = refresh(
        Ok(HttpResponse::new(200, SAME_KEY_TWICE)),
        Ok(HttpResponse::new(404, "no")),
    );

    let ids: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(ids, ["x", "x-2"]);
}

// ANT-06
#[test]
fn an_empty_summary_is_an_ok_account_with_no_windows() {
    let (snapshot, _) = refresh(
        Ok(HttpResponse::new(200, EMPTY_SUMMARY)),
        Ok(HttpResponse::new(404, "no")),
    );

    assert_eq!(snapshot.status, Status::Ok);
    assert!(snapshot.windows.is_empty());
}

// ANT-07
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

// ANT-08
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

// ANT-09
#[test]
fn a_rate_limit_and_a_server_error_are_told_apart() {
    assert_eq!(refused(429, "slow down").status, Status::RateLimited);
    assert_eq!(refused(500, "boom").status, Status::Unavailable);
    assert_eq!(refused(403, "no license").status, Status::Unavailable);
}

// ANT-10
#[test]
fn a_body_without_a_summary_or_with_broken_json_is_unavailable() {
    let no_summary = refused(200, r#"{"buckets":[{"remainingFraction":1}]}"#);
    assert_eq!(no_summary.status, Status::Unavailable);
    assert!(error_message(&no_summary).contains("quota summary"));

    let broken = refused(200, "{");
    assert_eq!(broken.status, Status::Unavailable);
    assert!(error_message(&broken).contains("malformed JSON"));
}

// ANT-11
#[test]
fn a_transport_error_is_unavailable() {
    let replay = Replay::new(vec![Err(HttpError::Timeout)]);
    let snapshot = merged(&account(None), &replay);

    assert_eq!(snapshot.status, Status::Unavailable);
    assert!(error_message(&snapshot).contains("timed out"));
}

// ANT-12
#[test]
fn a_token_is_required_and_naming_none_makes_no_request() {
    let replay = Replay::new(Vec::new());
    let failure = attempt(&account(None), &replay, &without_token()).expect_err("no credential");

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(failure.message.contains("needs a credential"));
    assert!(replay.requests().is_empty());
}

// ANT-13
#[test]
fn a_configured_host_replaces_the_default_one() {
    let replay = Replay::new(vec![recorded_quota(), recorded_plan()]);
    let snapshot = merged(&account(Some("https://example.test/")), &replay);

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(
        replay.requests()[0].url,
        "https://example.test/v1alpha:fetchQuotaStatus"
    );
}

// ANT-14
#[test]
fn an_absent_fraction_is_an_exhausted_window_not_a_missing_one() {
    let (snapshot, _) = refresh(
        Ok(HttpResponse::new(200, EXHAUSTED)),
        Ok(HttpResponse::new(404, "no")),
    );

    assert_eq!(snapshot.status, Status::Ok);
    let ids: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(
        ids,
        ["3p-weekly", "3p-5h"],
        "the exhausted bucket keeps its window"
    );

    let exhausted = &snapshot.windows[1];
    assert_eq!(exhausted.remaining_percent, Some(0.0));
    assert_eq!(exhausted.used_percent, Some(100.0));
    assert_eq!(exhausted.duration_secs, Some(18_000));
    assert_eq!(
        exhausted.resets_at,
        Some("2026-11-26T11:24:34Z".parse().expect("timestamp"))
    );
}
