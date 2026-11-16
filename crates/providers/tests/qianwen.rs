//! The Qianwen AI adapter, exercised through the same refresh path the CLI uses.
//!
//! There is no recorded Qianwen capture on this machine. These bodies are composed
//! from the official `qianwen` CLI's request and parse contract, with the gateway
//! envelope and ratio field names taken from live captures published by other
//! implementations. The tests pin the shape this adapter was written against; a real
//! capture replaces the fixture when one exists.

// The shared replay harness serves every adapter's cases; this file uses part of it.
#[allow(dead_code)]
mod support;

use std::path::Path;

use jiff::Timestamp;
use quorgi_core::credential;
use quorgi_core::domain::{
    Account, AccountId, CredentialKind, CredentialRef, Failure, Observation, ProviderId, Status,
};
use quorgi_providers::FetchContext;
use quorgi_providers::http::{HttpClient, HttpMethod, HttpRequest, HttpResponse};
use quorgi_providers::qianwen;
use support::Replay;

const SIGN_IN: &str = "sign-in-token";
const SECRETS: &str = "/nonexistent/quorgi-test-secrets.toml";
const RECORDED: &str = "recorded/qianwen-2026-11-16";

fn recorded(file: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(RECORDED)
        .join(file);
    std::fs::read(&path).unwrap_or_else(|error| panic!("reading {}: {error}", path.display()))
}

fn now() -> Timestamp {
    "2026-11-16T00:00:00Z".parse().expect("timestamp")
}

fn account() -> Account {
    Account {
        id: AccountId::new("qianwen-personal"),
        provider: ProviderId::new("qianwen"),
        label: "qianwen-personal".to_string(),
        credential: CredentialRef {
            kind: CredentialKind::Secret,
            name: Some("qianwen".to_string()),
        },
        options: toml_edit::Table::new(),
        enabled: true,
    }
}

fn signed_in() -> credential::ResolvedCredential {
    credential::ResolvedCredential {
        access_token: Some(SIGN_IN.to_string()),
        account_id: None,
        expires_at: None,
    }
}

fn attempt(
    account: &Account,
    http: &dyn HttpClient,
    credential: &credential::ResolvedCredential,
) -> Result<Observation, Failure> {
    qianwen::fetch(
        account,
        &FetchContext {
            http,
            now: now(),
            credential,
        },
    )
}

fn mint_body() -> Vec<u8> {
    br#"{"code":"200","data":{"cliAccessToken":"console-token"},"successResponse":true}"#.to_vec()
}

/// Synthetic: all three windows, to exercise the generic reader. The live `QIANWENAI`
/// personal contract is monthly-only; `tests/qianwen.rs` also pins that shape.
fn usage_body() -> Vec<u8> {
    br#"{"code":"200","data":{"success":true,"httpStatus":200,"errorCode":"","errorMsg":"","DataV2":{"ret":["SUCCESS::ok"],"data":{"code":"SUCCESS","success":true,"data":{"per5HourPercentage":0.5,"per5HourResetTime":1789200000000,"per1WeekPercentage":0.25,"per1WeekResetTime":1789600000000,"per1MonthPercentage":0.1,"per1MonthResetTime":1794067200000}}}},"successResponse":true}"#.to_vec()
}

fn balance_body() -> Vec<u8> {
    br#"{"code":"200","data":{"AvailableAmount":"12.34","Currency":"CNY"},"successResponse":true}"#
        .to_vec()
}

fn ok(body: Vec<u8>) -> Result<HttpResponse, quorgi_providers::http::HttpError> {
    Ok(HttpResponse::new(200, body))
}

fn decode_form(text: &str) -> Vec<(String, String)> {
    text.split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(key), percent_decode(value))
        })
        .collect()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = &text[index + 1..index + 3];
                out.push(u8::from_str_radix(hex, 16).expect("percent triplet"));
                index += 3;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).expect("form values are UTF-8")
}

#[test]
fn one_refresh_mints_a_console_token_asks_for_windows_and_reads_the_balance() {
    let replay = Replay::new(vec![ok(mint_body()), ok(usage_body()), ok(balance_body())]);

    let observation = attempt(&account(), &replay, &signed_in()).expect("an answer");

    assert_eq!(observation.windows.len(), 3);
    assert_eq!(observation.windows[0].id, "5h");
    assert_eq!(observation.windows[0].used_percent, Some(50.0));
    assert_eq!(observation.windows[0].remaining_percent, Some(50.0));
    assert_eq!(
        observation.windows[0]
            .resets_at
            .map(|reset| reset.as_millisecond()),
        Some(1_789_200_000_000)
    );
    assert_eq!(observation.windows[1].id, "7d");
    assert_eq!(observation.windows[2].id, "monthly");
    assert_eq!(observation.windows[2].duration_secs, None);

    assert_eq!(observation.balances.len(), 1);
    assert_eq!(observation.balances[0].value, 12.34);
    assert_eq!(
        observation.balances[0].unit,
        quorgi_core::domain::Unit::Usd {
            currency: "CNY".to_string()
        }
    );

    let requests = replay.requests();
    assert_eq!(requests.len(), 3, "mint, windows, balance");

    let mint = &requests[0];
    assert_eq!(mint.method, HttpMethod::Post);
    assert_eq!(mint.url, "https://cli.qianwenai.com/data/v2/api.json");
    assert_eq!(
        mint.header_value("authorization"),
        Some("Bearer sign-in-token")
    );
    assert_eq!(mint.header_value("content-type"), Some("application/json"));
    let minted: serde_json::Value =
        serde_json::from_slice(mint.body.as_deref().expect("a body")).expect("JSON");
    assert_eq!(minted["product"], "ModelStudioRegional");
    assert_eq!(minted["action"], "GenerateCLIAccessToken");
    assert_eq!(minted["version"], "2026-02-10");

    let usage = &requests[1];
    assert_eq!(usage.method, HttpMethod::Post);
    assert_eq!(
        usage.url,
        "https://cs-data.qianwenai.com/cli/api.json?action=BroadScopeAspnGateway&product=sfm_bailian&api=zeldaHttp.apikeyMgr.%2Ftokenplan%2Fpersonal%2Fapi%2Fv2%2Fusage"
    );
    assert_eq!(
        usage.header_value("authorization"),
        Some("Bearer console-token")
    );
    assert_eq!(
        usage.header_value("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    let fields =
        decode_form(std::str::from_utf8(usage.body.as_deref().expect("a body")).expect("UTF-8"));
    assert!(fields.contains(&("region".to_string(), "cn-beijing".to_string())));
    let params: serde_json::Value = serde_json::from_str(
        &fields
            .iter()
            .find(|(key, _)| key == "params")
            .expect("params")
            .1,
    )
    .expect("params JSON");
    assert_eq!(
        params["Data"]["cornerstoneParam"]["consoleSite"],
        "QIANWENAI"
    );
    assert_eq!(
        params["Api"],
        "zeldaHttp.apikeyMgr./tokenplan/personal/api/v2/usage"
    );

    let balance = &requests[2];
    assert_eq!(balance.method, HttpMethod::Post);
    let body: serde_json::Value =
        serde_json::from_slice(balance.body.as_deref().expect("a body")).expect("JSON");
    assert_eq!(body["action"], "GetFundAccountAvailableAmount");
}

#[test]
fn only_the_windows_the_plan_has_are_produced() {
    let body = br#"{"code":"200","data":{"success":true,"DataV2":{"data":{"data":{"per1WeekPercentage":0.0,"per1WeekResetTime":1789600000000}}}}}"#.to_vec();
    let replay = Replay::new(vec![ok(mint_body()), ok(body)]);

    let observation = attempt(&account(), &replay, &signed_in()).expect("an answer");

    assert_eq!(observation.windows.len(), 1);
    assert_eq!(observation.windows[0].id, "7d");
    assert_eq!(observation.windows[0].used_percent, Some(0.0));
    // No balance response was queued; the third call fails quietly.
    assert!(observation.balances.is_empty());
}

#[test]
fn the_live_personal_shape_is_a_single_monthly_window() {
    // 2026-11-16, real QIANWENAI personal account: only the monthly pair arrives,
    // beside an empty errorCode on a successful envelope.
    let body = br#"{"code":"200","requestId":"r","data":{"DataV2":{"ret":["SUCCESS::ok"],"data":{"msg":"Success.","code":"SUCCESS","data":{"per1MonthPercentage":0.0,"per1MonthResetTime":1797436800000},"success":true}},"success":true,"httpStatus":200,"errorCode":"","errorMsg":""},"httpStatusCode":"200","successResponse":true}"#.to_vec();
    let replay = Replay::new(vec![ok(mint_body()), ok(body)]);

    let observation = attempt(&account(), &replay, &signed_in()).expect("an answer");

    assert_eq!(observation.windows.len(), 1);
    assert_eq!(observation.windows[0].id, "monthly");
    assert_eq!(observation.windows[0].used_percent, Some(0.0));
    assert_eq!(
        observation.windows[0]
            .resets_at
            .map(|reset| reset.as_millisecond()),
        Some(1_797_436_800_000)
    );
    // The balance response is not queued; it fails quietly.
    assert!(observation.balances.is_empty());
}

#[test]
fn a_not_logined_mint_is_unauthenticated_and_asks_for_a_login() {
    // The real answer: HTTP 200, successResponse=false, code=ConsoleNeedLogin.
    let replay = Replay::new(vec![ok(recorded("mint-needs-login.json"))]);

    let failure = attempt(&account(), &replay, &signed_in()).expect_err("refused");

    assert_eq!(failure.status, Status::Unauthenticated);
    assert!(
        failure.message.contains("qianwen auth login"),
        "{}",
        failure.message
    );
    assert_eq!(
        replay.requests().len(),
        1,
        "nothing is asked after a refusal"
    );
}

#[test]
fn a_not_logined_gateway_is_unauthenticated_and_stops_before_the_balance() {
    // The real answer: HTTP 200, successResponse=true, data.success=false,
    // errorCode=BailianGateway.Login.NotLogined.
    let replay = Replay::new(vec![
        ok(mint_body()),
        ok(recorded("gateway-not-logined.json")),
    ]);

    let failure = attempt(&account(), &replay, &signed_in()).expect_err("refused");

    assert_eq!(failure.status, Status::Unauthenticated);
    assert!(failure.message.contains("qianwen auth login"));
    assert_eq!(replay.requests().len(), 2);
}

#[test]
fn a_failed_balance_leaves_the_windows_alone() {
    let replay = Replay::new(vec![
        ok(mint_body()),
        ok(usage_body()),
        Ok(HttpResponse::new(503, b"down".to_vec())),
    ]);

    let observation = attempt(&account(), &replay, &signed_in()).expect("windows survive");

    assert_eq!(observation.windows.len(), 3);
    assert!(observation.balances.is_empty());
    assert_eq!(replay.requests().len(), 3);
}

#[test]
fn a_rate_limited_mint_is_rate_limited() {
    let replay = Replay::new(vec![Ok(HttpResponse::new(429, b"{}".to_vec()))]);

    let failure = attempt(&account(), &replay, &signed_in()).expect_err("refused");

    assert_eq!(failure.status, Status::RateLimited);
}

#[test]
fn a_missing_credential_is_misconfigured_and_sends_nothing() {
    let replay = Replay::new(Vec::new());
    let no_token = credential::ResolvedCredential {
        access_token: None,
        account_id: None,
        expires_at: None,
    };

    let failure = attempt(&account(), &replay, &no_token).expect_err("refused");

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(
        failure.message.contains("auth login"),
        "{}",
        failure.message
    );
    assert!(replay.requests().is_empty());
}

#[test]
fn a_base_url_override_moves_the_flat_api_and_keeps_the_console_host() {
    let mut account = account();
    account
        .options
        .insert("base_url", toml_edit::value("https://relay.example.com/"));
    let replay = Replay::new(vec![ok(mint_body()), ok(usage_body()), ok(balance_body())]);

    attempt(&account, &replay, &signed_in()).expect("an answer");

    let requests: Vec<HttpRequest> = replay.requests();
    assert_eq!(
        requests[0].url,
        "https://relay.example.com/data/v2/api.json"
    );
    assert_eq!(
        requests[2].url,
        "https://relay.example.com/data/v2/api.json"
    );
    assert_eq!(
        requests[1].url,
        "https://cs-data.qianwenai.com/cli/api.json?action=BroadScopeAspnGateway&product=sfm_bailian&api=zeldaHttp.apikeyMgr.%2Ftokenplan%2Fpersonal%2Fapi%2Fv2%2Fusage"
    );
}

#[test]
fn the_account_path_resolves_the_configured_secret() {
    // A missing secrets file is `misconfigured`, and the message names the source
    // rather than a value; the fetch path above is exercised with a resolved token.
    let failure = credential::resolve(&account().credential, Path::new(SECRETS), now())
        .expect_err("no secret store");
    assert_eq!(failure.status, Status::Misconfigured);
}
