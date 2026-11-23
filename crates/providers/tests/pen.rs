//! The pen.dev adapter, exercised through the same refresh path the CLI uses.
//!
//! `tests/fixtures/recorded/pen-2026-11-23/` holds the three bodies this machine
//! captured on 2026-11-23: a Pro account's usage summary, the upgrade options that name
//! the plan, and the 401 a missing or invalid token receives. Every other body here is
//! written in the case, including the free-plan shape: those limits come from
//! https://www.pen.dev/pricing rather than from an account on this machine, so they live
//! beside the assertions and not in a directory that says `synthetic = false`.
//!
//! Each case composes a refresh the way the CLI does: the credential is already
//! resolved, the adapter makes its two calls and normalises what came back, and the
//! coordinator's merge is reproduced with [`Snapshot::observed`] / [`Snapshot::failed`],
//! so the assertions read the stored answer rather than a half-built one.

// The shared replay harness serves every adapter's cases; this file uses part of it.
#[allow(dead_code)]
mod support;

use std::fs;

use jiff::Timestamp;
use quorgi_core::credential::ResolvedCredential;
use quorgi_core::domain::{
    Account, AccountId, Amount, CredentialKind, CredentialRef, Failure, Observation, ProviderId,
    Snapshot, Status, Unit, WindowKind,
};
use quorgi_core::redact::TOKEN_PLACEHOLDER;
use quorgi_providers::FetchContext;
use quorgi_providers::http::{HttpClient, HttpError, HttpMethod, HttpResponse};
use quorgi_providers::pen;
use support::Replay;

const RECORDED: &str = "recorded/pen-2026-11-23";

/// A session token this test invented. The capture is the service's bare refusal, so
/// the redaction case puts this where a body would echo what was sent.
const TOKEN: &str = "pen-test-session-token";

/// Synthetic: the free plan, stating only what the pricing page publishes — five agent
/// days and twenty-five generations — over the calendar month the terms of use state
/// for the free tier. The hosted-model allowance has no published number, so this body
/// does not invent one. No free account exists on this machine, which is why the body
/// is here and not in the recorded directory.
const FREE_PLAN: &str = r#"{
    "billingEnabled": false,
    "periodStart": "2026-11-01T00:00:00.000Z",
    "periodEnd": "2026-12-01T00:00:00.000Z",
    "resetsAt": "2026-12-01T00:00:00.000Z",
    "features": [
        {"key":"mcp_usage_days","name":"Active Days of MCP Usage","unit":"days","used":2,"limit":5,"remaining":3,"binary":false},
        {"key":"image_generations","name":"Max Number of Image Generations","unit":"generations","used":4,"limit":25,"remaining":21,"binary":false},
        {"key":"premium_image_models","name":"Premium image models","unit":"availability","used":0,"limit":"unlimited","remaining":"unlimited","binary":true},
        {"key":"pen_inference","name":"pen.dev Inference Access","unit":"availability","used":0,"limit":"unlimited","remaining":"unlimited","binary":true}
    ]
}"#;

/// Synthetic: a feature switched off. The vendor's own client says a binary feature is
/// disabled by a configured limit of zero, which is the shape that would otherwise read
/// as an exhausted allowance.
const DISABLED_BINARY: &str = r#"{
    "features": [
        {"key":"premium_image_models","name":"Premium image models","unit":"availability","used":0,"limit":0,"remaining":0,"binary":true}
    ]
}"#;

/// Synthetic: the recorded capture with one generation allowance half spent.
const HALF_USED: &str = r#"{
    "features": [
        {"key":"image_generations","name":"Max Number of Image Generations","unit":"generations","used":175,"limit":350,"remaining":175,"binary":false}
    ]
}"#;

/// Synthetic: the same allowance with its numbers spelled as strings, and an unlimited
/// feature beside it so the two readings meet in one body.
const LENIENT: &str = r#"{
    "features": [
        {"key":"image_generations","unit":"generations","used":"175","limit":"350","remaining":"175","binary":false},
        {"key":"mcp_usage_days","unit":"days","used":"0","limit":"unlimited","remaining":"unlimited","binary":false}
    ]
}"#;

/// Synthetic: two features the provider keyed the same way, which only a body written
/// here can produce.
const SAME_KEY_TWICE: &str = r#"{
    "features": [
        {"key":"x","name":"First","unit":"generations","used":1,"limit":10,"remaining":9,"binary":false},
        {"key":"x","name":"Second","unit":"generations","used":2,"limit":20,"remaining":18,"binary":false}
    ]
}"#;

fn now() -> Timestamp {
    "2026-11-23T00:00:00Z".parse().expect("timestamp")
}

fn at(text: &str) -> Timestamp {
    text.parse().expect("timestamp")
}

fn recorded(file: &str) -> Vec<u8> {
    fs::read(support::fixture(RECORDED, file)).expect("the recorded body")
}

fn recorded_usage() -> Result<HttpResponse, HttpError> {
    Ok(HttpResponse::new(200, recorded("usage.json")))
}

fn recorded_plan() -> Result<HttpResponse, HttpError> {
    Ok(HttpResponse::new(200, recorded("upgrade.json")))
}

/// A pen.dev account, optionally naming its own host.
fn account(base: Option<&str>) -> Account {
    let mut account = Account {
        id: AccountId::new("pen-personal"),
        provider: ProviderId::new("pen"),
        label: "pen-personal".to_string(),
        credential: CredentialRef {
            kind: CredentialKind::File,
            name: Some("~/.pencil/session-desktop.json".to_string()),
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
    pen::fetch(
        account,
        &FetchContext {
            http,
            now: now(),
            credential,
        },
    )
}

/// The snapshot the coordinator would store for one attempt with a session token.
fn merged(account: &Account, http: &dyn HttpClient) -> Snapshot {
    let previous = Snapshot::unrefreshed(account);
    match attempt(account, http, &with_token()) {
        Ok(observation) => Snapshot::observed(account, now(), observation),
        Err(failure) => Snapshot::failed(&previous, failure),
    }
}

/// One refresh against the two calls pen makes: this usage answer, then this plan answer.
fn refresh(
    usage: Result<HttpResponse, HttpError>,
    plan: Result<HttpResponse, HttpError>,
) -> (Snapshot, Replay) {
    let replay = Replay::new(vec![usage, plan]);
    let snapshot = merged(&account(None), &replay);
    (snapshot, replay)
}

/// The recorded Pro capture, which every happy case starts from.
fn captured() -> (Snapshot, Replay) {
    let (snapshot, replay) = refresh(recorded_usage(), recorded_plan());
    assert_eq!(snapshot.status, Status::Ok, "{:?}", snapshot.error);
    (snapshot, replay)
}

/// One refresh the usage call refuses, with no plan answer queued behind it.
fn refused(status: u16, body: impl Into<Vec<u8>>) -> (Snapshot, Replay) {
    let replay = Replay::new(vec![Ok(HttpResponse::new(status, body))]);
    let snapshot = merged(&account(None), &replay);
    (snapshot, replay)
}

fn error_message(snapshot: &Snapshot) -> &str {
    &snapshot.error.as_ref().expect("an error").message
}

fn amount(value: f64, unit: Unit) -> Amount {
    Amount { value, unit }
}

/// The billing period the recorded usage body states, in seconds.
///
/// Read out of the body rather than written here, so a change to the capture's period
/// moves the expectation with it instead of failing as an unexplained number.
fn stated_period_secs() -> u64 {
    let body: serde_json::Value =
        serde_json::from_slice(&recorded("usage.json")).expect("the capture is JSON");
    let start: Timestamp = body["periodStart"]
        .as_str()
        .expect("periodStart")
        .parse()
        .expect("a timestamp");
    let end: Timestamp = body["periodEnd"]
        .as_str()
        .expect("periodEnd")
        .parse()
        .expect("a timestamp");

    u64::try_from(end.as_second() - start.as_second()).expect("a period that moves forward")
}

// PEN-01
#[test]
fn the_recorded_capture_names_the_plan_in_a_second_call() {
    // The usage summary carries no plan name, so the label costs a second call; the
    // capture shows both arriving with the same session token.
    let (snapshot, replay) = captured();

    assert_eq!(snapshot.status, Status::Ok);
    assert_eq!(snapshot.plan.as_deref(), Some("Sample"));
    assert!(
        snapshot.balances.is_empty(),
        "pen.dev holds no prepaid money"
    );
    assert!(!snapshot.unlimited);
    assert_eq!(
        snapshot.source_time, None,
        "the body states its billing period, not when it was observed"
    );

    let requests = replay.requests();
    assert_eq!(requests.len(), 2, "usage, then the plan");
    assert_eq!(requests[0].method, HttpMethod::Get);
    assert_eq!(requests[0].url, "https://api.pen.dev/usage/summary");
    assert_eq!(requests[0].body, None);
    assert_eq!(requests[1].method, HttpMethod::Post);
    assert_eq!(
        requests[1].url,
        "https://api.pen.dev/public/upgrade-options"
    );
    assert_eq!(
        requests[1].body.as_deref(),
        Some(&b"{}"[..]),
        "the read-only plan call sends an empty object, not nothing"
    );

    let bearer = format!("Bearer {TOKEN}");
    for request in &requests {
        assert_eq!(
            request.header_value("Authorization"),
            Some(bearer.as_str()),
            "{}",
            request.url
        );
    }
}

// PEN-02
#[test]
fn only_features_with_a_numeric_bound_become_windows() {
    // The capture states six features and two allowances: an unlimited limit is no
    // bound, a capability cap is never spent, and a binary feature is an availability
    // gate. The two that remain keep the provider's order.
    let (snapshot, _) = captured();

    assert_eq!(snapshot.windows.len(), 2);
    let ids: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(ids, ["image_generations", "pen_inference_budget_usd"]);

    for absent in [
        "mcp_usage_days",
        "parallel_agents",
        "premium_image_models",
        "pen_inference",
    ] {
        assert!(
            !snapshot.windows.iter().any(|window| window.id == absent),
            "{absent} is not an allowance"
        );
    }

    let images = &snapshot.windows[0];
    assert_eq!(images.name, "images", "the sentence becomes one word");
    assert_eq!(
        images.used,
        Some(amount(0.0, Unit::Unknown)),
        "generations are a unit quorgi has no name for"
    );
    assert_eq!(images.limit, Some(amount(350.0, Unit::Unknown)));
    assert_eq!(images.remaining, Some(amount(350.0, Unit::Unknown)));

    let credit = &snapshot.windows[1];
    assert_eq!(credit.name, "inference");
    assert_eq!(
        credit.used,
        Some(amount(
            0.0,
            Unit::Usd {
                currency: "USD".to_string()
            }
        )),
        "the credit is money, not a bare count"
    );
    assert_eq!(
        credit.limit,
        Some(amount(
            20.0,
            Unit::Usd {
                currency: "USD".to_string()
            }
        ))
    );
    assert_eq!(
        credit.remaining,
        Some(amount(
            20.0,
            Unit::Usd {
                currency: "USD".to_string()
            }
        ))
    );
}

// PEN-03
#[test]
fn every_window_recurs_on_the_period_the_body_states() {
    // Six features share one billing period, so every window carries the same reset and
    // duration and none of them is promoted above the others.
    let (snapshot, _) = captured();
    let expected = stated_period_secs();

    for window in &snapshot.windows {
        assert_eq!(
            window.resets_at,
            Some(at("2027-01-31T00:00:00Z")),
            "{}",
            window.id
        );
        assert_eq!(window.duration_secs, Some(expected), "{}", window.id);
        assert_eq!(window.kind, WindowKind::Recurring, "{}", window.id);
        assert_eq!(window.starts_at, None, "{}", window.id);
        assert_eq!(
            window.expires_at, None,
            "{}: a refilling allowance does not expire",
            window.id
        );
        assert!(
            !window.primary,
            "{}: the coordinator picks one (C30)",
            window.id
        );
    }
}

// PEN-04
#[test]
fn percentages_are_derived_from_used_and_limit() {
    // The body's `percentage` field is a boolean saying the feature is expressed as a
    // percentage, not a percentage, so the split comes from used over limit.
    let (snapshot, _) = captured();
    let images = &snapshot.windows[0];
    assert_eq!(images.used_percent, Some(0.0));
    assert_eq!(images.remaining_percent, Some(100.0));

    let (half, _) = refresh(Ok(HttpResponse::new(200, HALF_USED)), recorded_plan());
    let images = &half.windows[0];
    assert_eq!(images.used, Some(amount(175.0, Unit::Unknown)));
    assert_eq!(images.limit, Some(amount(350.0, Unit::Unknown)));
    assert_eq!(images.used_percent, Some(50.0));
    assert_eq!(images.remaining_percent, Some(50.0));
}

// PEN-05
#[test]
fn the_free_plan_reports_the_agent_days_it_can_run_out_of() {
    // These limits come from https://www.pen.dev/pricing, not from an account here,
    // which is why this body is written in the case rather than in the recorded
    // directory. On this plan the agent-days key states a number, so it earns a row.
    let (free, _) = refresh(Ok(HttpResponse::new(200, FREE_PLAN)), recorded_plan());

    assert_eq!(free.status, Status::Ok, "{:?}", free.error);
    assert_eq!(free.windows.len(), 2, "days and generations");

    let days = &free.windows[0];
    assert_eq!(days.name, "agent days");
    assert_eq!(days.used, Some(amount(2.0, Unit::Unknown)));
    assert_eq!(
        days.limit,
        Some(amount(5.0, Unit::Unknown)),
        "the published free allowance"
    );
    assert_eq!(days.remaining, Some(amount(3.0, Unit::Unknown)));
    assert_eq!(days.used_percent, Some(40.0));

    assert_eq!(free.windows[1].name, "images");
    assert_eq!(free.windows[1].limit, Some(amount(25.0, Unit::Unknown)));
}

// PEN-06
#[test]
fn a_number_sent_as_a_string_is_still_a_number() {
    // C26: the provider spells a limit as `"350"` or as `"unlimited"` in the same field,
    // so the readers have to tell a bound from a word.
    let (snapshot, _) = refresh(Ok(HttpResponse::new(200, LENIENT)), recorded_plan());

    assert_eq!(snapshot.status, Status::Ok, "{:?}", snapshot.error);
    assert_eq!(
        snapshot.windows.len(),
        1,
        "the unlimited feature has no bound to report"
    );

    let window = &snapshot.windows[0];
    assert_eq!(window.limit, Some(amount(350.0, Unit::Unknown)));
    assert_eq!(window.used, Some(amount(175.0, Unit::Unknown)));
    assert_eq!(window.remaining, Some(amount(175.0, Unit::Unknown)));
    assert_eq!(window.used_percent, Some(50.0));
    assert_eq!(window.remaining_percent, Some(50.0));
}

// PEN-07
#[test]
fn the_feature_list_must_be_present_and_each_entry_is_read_on_its_own() {
    // An empty object is a body this adapter cannot read, not an account with nothing
    // metered: only a present list can say that. Both messages are asserted whole so a
    // wording change fails here.
    let (empty, empty_replay) = refused(200, "{}");
    assert_eq!(empty.status, Status::Unavailable);
    assert_eq!(
        error_message(&empty),
        "provider returned HTTP 200 without a feature list"
    );
    assert_eq!(
        empty_replay.requests().len(),
        1,
        "a refused usage call is not followed by a plan call"
    );

    // One entry that is not a feature costs that entry, not the answer.
    let (partial, _) = refresh(
        Ok(HttpResponse::new(
            200,
            r#"{"features":["nonsense",{"key":"image_generations","name":"Images","unit":"generations","used":1,"limit":350,"remaining":349,"binary":false},null]}"#,
        )),
        recorded_plan(),
    );
    assert_eq!(partial.status, Status::Ok, "{:?}", partial.error);
    assert_eq!(partial.windows.len(), 1);
    assert_eq!(partial.windows[0].id, "image_generations");

    let (malformed, malformed_replay) = refused(200, r#"{"features":"#);
    assert_eq!(malformed.status, Status::Unavailable);
    assert_eq!(
        error_message(&malformed),
        "provider returned HTTP 200 with malformed JSON"
    );
    assert_eq!(malformed_replay.requests().len(), 1);
}

#[test]
fn an_empty_feature_list_is_an_answer_and_a_disabled_feature_is_not_a_row() {
    // A present list with nothing in it says the account meters nothing right now,
    // which is different from a body that carries no list at all (PEN-07).
    let (empty, _) = refresh(
        Ok(HttpResponse::new(200, r#"{"features":[]}"#)),
        recorded_plan(),
    );
    assert_eq!(empty.status, Status::Ok, "{:?}", empty.error);
    assert!(empty.windows.is_empty());
    assert_eq!(
        empty.plan.as_deref(),
        Some("Sample"),
        "the plan still answers when nothing is metered"
    );

    // A binary feature is dropped whether or not it also states a number: switched off,
    // it states a zero, and a zero would read as an exhausted allowance.
    let (disabled, _) = refresh(Ok(HttpResponse::new(200, DISABLED_BINARY)), recorded_plan());
    assert_eq!(disabled.status, Status::Ok, "{:?}", disabled.error);
    assert!(
        disabled.windows.is_empty(),
        "a disabled feature is not a quota"
    );
}

// PEN-08
#[test]
fn the_recorded_refusal_is_unauthenticated_and_quotes_the_service() {
    // The capture holds the same bare body for a request with no Authorization header
    // and one with a deliberately invalid token: the provider does not tell them apart.
    for file in ["unauthorized.json", "unauthorized-with-token.json"] {
        let (snapshot, replay) = refused(401, recorded(file));

        assert_eq!(snapshot.status, Status::Unauthenticated, "{file}");
        assert_eq!(
            error_message(&snapshot),
            "provider rejected the session token (HTTP 401): Unauthorized",
            "{file}"
        );
        assert_eq!(replay.requests().len(), 1, "{file}");
    }
}

// PEN-09
#[test]
fn a_refusal_is_classified_by_its_status() {
    // Only 401 was observed, so everything else keeps the shared reading; 403 is left
    // ungrouped because this provider never said a forbidden user is an unauthenticated
    // one.
    for (status, expected, wording) in [
        (
            429,
            Status::RateLimited,
            "provider rate limited the request (HTTP 429)",
        ),
        (500, Status::Unavailable, "provider returned HTTP 500"),
        (403, Status::Unavailable, "provider returned HTTP 403"),
    ] {
        let (snapshot, replay) = refused(status, "");
        assert_eq!(snapshot.status, expected, "HTTP {status}");
        assert_eq!(error_message(&snapshot), wording, "HTTP {status}");
        assert_eq!(replay.requests().len(), 1, "HTTP {status}");
    }

    let transport = Replay::failing(HttpError::Transport("connection reset by peer".to_string()));
    let snapshot = merged(&account(None), &transport);
    assert_eq!(snapshot.status, Status::Unavailable);
    assert_eq!(
        error_message(&snapshot),
        "network error: connection reset by peer"
    );

    let timeout = Replay::failing(HttpError::Timeout);
    let snapshot = merged(&account(None), &timeout);
    assert_eq!(snapshot.status, Status::Unavailable);
    assert_eq!(error_message(&snapshot), "request timed out");
}

// PEN-10
#[test]
fn a_failed_plan_call_costs_only_the_plan() {
    // The plan decorates the numbers; losing it must not turn a readable usage summary
    // into a failed refresh.
    for plan_answer in [
        Ok(HttpResponse::new(500, "")),
        Ok(HttpResponse::new(401, recorded("unauthorized.json"))),
        Err(HttpError::Timeout),
    ] {
        let replay = Replay::new(vec![recorded_usage(), plan_answer]);
        let snapshot = merged(&account(None), &replay);

        assert_eq!(snapshot.status, Status::Ok, "{:?}", snapshot.error);
        assert_eq!(
            snapshot.windows.len(),
            2,
            "the usage numbers are the observation"
        );
        assert_eq!(snapshot.plan, None);
        assert_eq!(replay.requests().len(), 2);
    }
}

// PEN-11
#[test]
fn an_account_with_no_credential_is_misconfigured_and_asks_nothing() {
    let replay = Replay::new(vec![]);

    let failure = attempt(&account(None), &replay, &without_token()).expect_err("no credential");

    assert_eq!(failure.status, Status::Misconfigured);
    assert_eq!(
        failure.message,
        "the pen provider needs a credential, and this account declares none"
    );
    assert!(
        replay.requests().is_empty(),
        "a missing credential is answered before anything is sent"
    );
}

// PEN-12
#[test]
fn a_base_url_override_moves_both_endpoints_and_adds_each_path_once() {
    for (base, usage_url, plan_url) in [
        (
            "https://relay.example.com",
            "https://relay.example.com/usage/summary",
            "https://relay.example.com/public/upgrade-options",
        ),
        (
            "https://relay.example.com/",
            "https://relay.example.com/usage/summary",
            "https://relay.example.com/public/upgrade-options",
        ),
    ] {
        let replay = Replay::new(vec![recorded_usage(), recorded_plan()]);
        let snapshot = merged(&account(Some(base)), &replay);

        assert_eq!(snapshot.status, Status::Ok, "{base}");
        let requests = replay.requests();
        assert_eq!(requests.len(), 2, "{base}");
        assert_eq!(requests[0].url, usage_url, "{base}");
        assert_eq!(requests[1].url, plan_url, "{base}");
    }

    // A base pasted from the address bar already names one endpoint, and the join uses
    // it once — for that endpoint. The other call appends its own path to the pasted
    // one, so a base is right only for the endpoint it names; the host is what a person
    // should configure. Pinned because the doctor calls a pasted path "redundant" rather
    // than wrong, and the join is shared with every multi-endpoint adapter.
    for (base, usage_url, plan_url) in [
        (
            "https://relay.example.com/usage/summary",
            "https://relay.example.com/usage/summary",
            "https://relay.example.com/usage/summary/public/upgrade-options",
        ),
        (
            "https://relay.example.com/public/upgrade-options",
            "https://relay.example.com/public/upgrade-options/usage/summary",
            "https://relay.example.com/public/upgrade-options",
        ),
    ] {
        let replay = Replay::new(vec![recorded_usage(), recorded_plan()]);
        merged(&account(Some(base)), &replay);

        let requests = replay.requests();
        assert_eq!(requests[0].url, usage_url, "{base}");
        assert_eq!(requests[1].url, plan_url, "{base}");
    }
}

// PEN-13
#[test]
fn a_refusal_that_echoes_the_token_does_not_print_it() {
    // The capture's refusal is bare, but a provider is free to quote what was sent: the
    // exact secret is removed before the message reaches a person.
    let body = format!(r#"{{"message":"the session token {TOKEN} is not valid"}}"#);
    let (snapshot, _) = refused(401, body);
    let message = error_message(&snapshot);

    assert_eq!(snapshot.status, Status::Unauthenticated);
    assert!(!message.contains(TOKEN), "the token survived: {message}");
    assert!(
        message.contains(TOKEN_PLACEHOLDER),
        "the token is replaced, not dropped: {message}"
    );
}

// PEN-14
#[test]
fn repeated_feature_keys_get_a_suffix() {
    // The provider keys its features, so a repeated key reaches dedupe; a body written
    // here is the only way to produce the collision.
    let (snapshot, _) = refresh(Ok(HttpResponse::new(200, SAME_KEY_TWICE)), recorded_plan());

    assert_eq!(snapshot.status, Status::Ok, "{:?}", snapshot.error);
    let ids: Vec<&str> = snapshot
        .windows
        .iter()
        .map(|window| window.id.as_str())
        .collect();
    assert_eq!(ids, ["x", "x-2"]);
}
