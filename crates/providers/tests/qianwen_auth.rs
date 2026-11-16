//! The Qianwen login flow against a replayed auth service.
//!
//! The endpoint shapes are from the official CLI and from a live probe of
//! `t.qianwenai.com` on 2026-11-16: a PKCE challenge is mandatory, an unapproved code
//! answers `authorization_pending`, and `slow_down` grows the interval. The completion
//! body carries an opaque access token and its `ExpireTime`; no refresh endpoint
//! exists, so the flow stores no refresh token.

// The shared replay harness serves every adapter's cases; this file uses part of it.
#[allow(dead_code)]
mod support;

use std::time::Duration;

use jiff::Timestamp;
use quorgi_providers::http::{HttpError, HttpResponse};
use quorgi_providers::qianwen::auth::{self, Poll};
use support::Replay;

const AUTH_BASE: &str = "https://auth.example.test";

fn ok(body: &'static str) -> Result<HttpResponse, HttpError> {
    Ok(HttpResponse::new(200, body))
}

fn code_body() -> &'static str {
    r#"{"Data":{"Token":"device-code","ExpiresIn":300,"VerificationUrl":"https://account.qianwenai.com/sso/OIDCAuth?auth_token=secret","Interval":2},"RequestId":"r1","Success":true}"#
}

fn pending_body() -> &'static str {
    r#"{"Data":{"Status":"authorization_pending"},"RequestId":"r2","Success":true}"#
}

fn slow_down_body() -> &'static str {
    r#"{"Data":{"Status":"slow_down"},"RequestId":"r3","Success":true}"#
}

fn complete_body() -> &'static str {
    r#"{"Data":{"Status":"complete","Credentials":{"AccessToken":"access-token","RefreshToken":"refresh-token","ExpireTime":"2026-12-01T00:00:00Z","User":{"AliyunId":"user-1"}}},"RequestId":"r4","Success":true}"#
}

#[test]
fn a_login_starts_with_pkce_and_polls_to_completion() {
    let replay = Replay::new(vec![
        ok(code_body()),
        ok(pending_body()),
        ok(complete_body()),
    ]);

    let mut session = auth::start(&replay, AUTH_BASE).expect("the code is issued");
    assert_eq!(
        session.verification_url(),
        "https://account.qianwenai.com/sso/OIDCAuth?auth_token=secret"
    );
    assert_eq!(session.expires_in(), Duration::from_secs(300));
    assert_eq!(session.interval(), Duration::from_secs(2));

    assert!(matches!(session.poll(&replay), Ok(Poll::Pending)));
    let Poll::Complete(credentials) = session.poll(&replay).expect("the login completes") else {
        panic!("expected completion");
    };

    assert_eq!(credentials.access_token, "access-token");
    assert_eq!(credentials.user_label.as_deref(), Some("user-1"));
    assert_eq!(
        credentials.expires_at,
        Some(
            "2026-12-01T00:00:00Z"
                .parse::<Timestamp>()
                .expect("timestamp")
        )
    );

    let requests = replay.requests();
    assert_eq!(requests.len(), 3);
    assert!(requests[0].url.contains("code_challenge_method=S256"));
    assert!(requests[0].url.contains("code_challenge="));
    assert!(requests[0].url.contains("client_id="));
    assert!(requests[1].url.contains("token=device-code"));
    assert!(requests[1].url.contains("code_verifier="));
    assert!(
        requests[1]
            .header_value("user-agent")
            .is_some_and(|agent| agent.starts_with("quorgi/")),
        "the login identifies quorgi"
    );
}

#[test]
fn slow_down_grows_the_interval_by_five_seconds() {
    let replay = Replay::new(vec![ok(code_body()), ok(slow_down_body())]);
    let mut session = auth::start(&replay, AUTH_BASE).expect("the code is issued");

    assert!(matches!(session.poll(&replay), Ok(Poll::Pending)));

    assert_eq!(session.interval(), Duration::from_secs(7));
}

#[test]
fn a_denied_login_is_unauthenticated() {
    let replay = Replay::new(vec![
        ok(code_body()),
        ok(r#"{"Data":{"Status":"access_denied"},"Success":true}"#),
    ]);
    let mut session = auth::start(&replay, AUTH_BASE).expect("the code is issued");

    let failure = match session.poll(&replay) {
        Ok(_) => panic!("expected denial"),
        Err(failure) => failure,
    };

    assert_eq!(failure.status, quorgi_core::domain::Status::Unauthenticated);
    assert!(failure.message.contains("denied"), "{}", failure.message);
}

#[test]
fn an_expired_code_is_unauthenticated() {
    let replay = Replay::new(vec![
        ok(code_body()),
        ok(r#"{"Data":{"Status":"expired_token"},"Success":true}"#),
    ]);
    let mut session = auth::start(&replay, AUTH_BASE).expect("the code is issued");

    let failure = match session.poll(&replay) {
        Ok(_) => panic!("expected an expired code"),
        Err(failure) => failure,
    };

    assert_eq!(failure.status, quorgi_core::domain::Status::Unauthenticated);
    assert!(failure.message.contains("expired"), "{}", failure.message);
}

#[test]
fn a_code_response_without_a_device_token_is_unavailable() {
    let replay = Replay::new(vec![ok(r#"{"Data":{"ExpiresIn":300},"Success":true}"#)]);

    let failure = match auth::start(&replay, AUTH_BASE) {
        Ok(_) => panic!("expected no device code"),
        Err(failure) => failure,
    };

    assert_eq!(failure.status, quorgi_core::domain::Status::Unavailable);
}

#[test]
fn a_malformed_completion_does_not_invent_a_token() {
    let replay = Replay::new(vec![
        ok(code_body()),
        ok(
            r#"{"Data":{"Status":"complete","Credentials":{"ExpireTime":"2026-12-01T00:00:00Z"}},"Success":true}"#,
        ),
    ]);
    let mut session = auth::start(&replay, AUTH_BASE).expect("the code is issued");

    let failure = match session.poll(&replay) {
        Ok(_) => panic!("expected no token"),
        Err(failure) => failure,
    };

    assert_eq!(failure.status, quorgi_core::domain::Status::Unavailable);
}
