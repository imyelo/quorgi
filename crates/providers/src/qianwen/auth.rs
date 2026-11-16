//! The Qianwen AI login flow: PKCE device authorization, as the official CLI uses it.
//!
//! The platform has no public quota API that accepts an API key, and its management
//! token is only issued through `t.qianwenai.com`. The official `qianwen` CLI runs the
//! same flow and stores the result in the OS keychain; this module lets quorgi run it
//! without the CLI, so a machine with no Node and no qianwen install can still become
//! an account.
//!
//! # Why PKCE is mandatory
//!
//! A live probe on 2026-11-16 found `POST /cli/device/code` answers 400 without a
//! `code_challenge`; the CLI's own non-PKCE path is stale. This module always sends
//! `code_challenge_method=S256`, keeps the verifier in memory, and sends it with the
//! poll that completes the exchange.
//!
//! # No refresh
//!
//! The completion body carries a `RefreshToken`, but no refresh endpoint is documented
//! or used by the official CLI: `/cli/device/refresh`, `/cli/token/refresh` and
//! `/oauth/token` all answer 404. The token is therefore used until its stated
//! `ExpireTime`; when it lapses, the owner runs the login again. This module stores no
//! refresh token, because inventing a refresh path from an unused field would be a
//! guess.
//!
//! # What the caller receives
//!
//! [`start`] returns a [`Session`] carrying the verification URL and a poll method.
//! The caller prints the URL, waits at least [`Session::interval`] between polls, and
//! hands the successful [`Credentials`] to the managed credential store. This module
//! never writes a file and never sleeps: both are the caller's policy.

use std::time::Duration;

use jiff::Timestamp;
use serde_json::Value;
use sha2::{Digest, Sha256};

use quorgi_core::domain::{Failure, Status};
use quorgi_core::redact::Redactor;

use crate::common::{integer_value, truncate, unavailable};
use crate::http::{HttpClient, HttpRequest, USER_AGENT};

/// The auth service the device flow lives on.
pub const DEFAULT_AUTH_BASE_URL: &str = "https://t.qianwenai.com";

/// Where a device code is requested.
const DEVICE_CODE_PATH: &str = "/cli/device/code";
/// Where a device code is polled and exchanged.
const DEVICE_TOKEN_PATH: &str = "/cli/device/token";

/// The longest a server-issued device code may keep us waiting.
const MAX_DEVICE_CODE_SECS: u64 = 900;
/// The shortest poll interval we will honour, matching the RFC's floor.
const MIN_INTERVAL_SECS: u64 = 1;

/// One login attempt after its code has been issued.
///
/// The verifier is a secret for the duration of the exchange; it is never printed and
/// is redacted from any body this module quotes.
pub struct Session {
    base: String,
    client_id: String,
    verifier: String,
    device_code: String,
    verification_url: String,
    expires_in: u64,
    interval: u64,
    redactor: Redactor,
}

/// What one poll learned.
pub enum Poll {
    /// The person has not approved the login yet; poll again after the interval.
    Pending,
    /// The exchange completed; these are the credentials to store.
    Complete(Credentials),
}

/// The token and the facts the login response states about it.
pub struct Credentials {
    pub access_token: String,
    /// The server's `ExpireTime`, when it parsed. The token is opaque, so this is the
    /// only expiry quorgi can know before a request is refused.
    pub expires_at: Option<Timestamp>,
    /// The account label the response names, for a human-readable confirmation.
    pub user_label: Option<String>,
}

impl Session {
    /// The URL the person must open to approve the login.
    pub fn verification_url(&self) -> &str {
        &self.verification_url
    }

    /// How long the device code remains valid.
    pub fn expires_in(&self) -> Duration {
        Duration::from_secs(self.expires_in)
    }

    /// The minimum wait between polls. `slow_down` raises it.
    pub fn interval(&self) -> Duration {
        Duration::from_secs(self.interval)
    }

    /// One poll. A `Pending` result must be followed by a wait of [`Self::interval`].
    pub fn poll(&mut self, http: &dyn HttpClient) -> Result<Poll, Failure> {
        let url = format!(
            "{}{}?client_id={}&token={}&code_verifier={}",
            self.base,
            DEVICE_TOKEN_PATH,
            query_encode(&self.client_id),
            query_encode(&self.device_code),
            query_encode(&self.verifier)
        );
        let request = HttpRequest::post(url, Vec::new()).header("User-Agent", USER_AGENT);

        let response = http.execute(&request).map_err(|error| {
            unavailable(format!(
                "the Qianwen auth service did not answer: {}",
                self.redactor.redact(&error.to_string())
            ))
        })?;
        let body = String::from_utf8_lossy(&response.body);
        if !(200..300).contains(&response.status) {
            return Err(self.failure(response.status, &body));
        }
        let parsed: Value = serde_json::from_slice(&response.body).map_err(|_| {
            unavailable(format!(
                "the Qianwen auth service returned HTTP {} with malformed JSON",
                response.status
            ))
        })?;

        if parsed.get("Success").and_then(Value::as_bool) == Some(false) {
            return Err(self.failure(response.status, &body));
        }

        let data = parsed.get("Data").unwrap_or(&Value::Null);
        let status = data
            .get("Status")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();

        match status.as_str() {
            "authorization_pending" => Ok(Poll::Pending),
            "slow_down" => {
                // RFC 8628 §3.5: the interval grows by five seconds for every later
                // poll as well, not just the next one.
                self.interval = self.interval.saturating_add(5);
                Ok(Poll::Pending)
            }
            "access_denied" => Err(Failure::unauthenticated(
                "the Qianwen login was denied in the browser; no credential was stored",
            )),
            "expired_token" => Err(Failure::unauthenticated(
                "the Qianwen device code expired before it was approved; run the login again",
            )),
            "complete" => credentials(data),
            other => Err(unavailable(format!(
                "the Qianwen auth service returned an unknown device status \"{other}\""
            ))),
        }
    }

    fn failure(&self, status: u16, body: &str) -> Failure {
        let kind = match status {
            401 | 403 => Status::Unauthenticated,
            429 => Status::RateLimited,
            _ => Status::Unavailable,
        };
        let message = match kind {
            Status::Unauthenticated => {
                "the Qianwen auth service rejected the login; run the login again".to_string()
            }
            Status::RateLimited => {
                "the Qianwen auth service rate limited the login; wait and run it again".to_string()
            }
            _ => format!("the Qianwen auth service returned HTTP {status}"),
        };
        let snippet = truncate(&self.redactor.redact(body), 160);
        let message = if snippet.trim().is_empty() {
            message
        } else {
            format!("{message}: {snippet}")
        };

        Failure {
            status: kind,
            message: truncate(&message, 240),
        }
    }
}

/// Starts a login: generates PKCE material and a client id, then asks for a code.
pub fn start(http: &dyn HttpClient, base: &str) -> Result<Session, Failure> {
    let base = base.trim_end_matches('/');
    let verifier = verifier()?;
    let challenge = challenge(&verifier);
    let client_id = client_id()?;

    let url = format!(
        "{base}{DEVICE_CODE_PATH}?client_id={}&code_challenge={}&code_challenge_method=S256",
        query_encode(&client_id),
        query_encode(&challenge)
    );
    let request = HttpRequest::post(url, Vec::new()).header("User-Agent", USER_AGENT);
    let redactor = Redactor::new()
        .with_secret(verifier.clone())
        .with_secret(client_id.clone());

    let response = http.execute(&request).map_err(|error| {
        unavailable(format!(
            "the Qianwen auth service at {base} did not answer: {}",
            redactor.redact(&error.to_string())
        ))
    })?;
    let body = String::from_utf8_lossy(&response.body);
    if !(200..300).contains(&response.status) {
        return Err(start_failure(response.status, &body, &redactor));
    }

    let parsed: Value = serde_json::from_slice(&response.body).map_err(|_| {
        unavailable(format!(
            "the Qianwen auth service returned HTTP {} with malformed JSON",
            response.status
        ))
    })?;
    if parsed.get("Success").and_then(Value::as_bool) == Some(false) {
        return Err(start_failure(response.status, &body, &redactor));
    }

    let data = parsed
        .get("Data")
        .and_then(Value::as_object)
        .ok_or_else(|| unavailable("the Qianwen auth service answered without a device code"))?;
    let device_code = data
        .get("Token")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| unavailable("the Qianwen auth service answered without a device code"))?;
    let verification_url = data
        .get("VerificationUrl")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or_else(|| {
            unavailable("the Qianwen auth service answered without a verification URL")
        })?;
    let expires_in = data
        .get("ExpiresIn")
        .and_then(integer_value)
        .unwrap_or(300)
        .clamp(1, MAX_DEVICE_CODE_SECS as i64) as u64;
    let interval = data
        .get("Interval")
        .and_then(integer_value)
        .unwrap_or(2)
        .max(MIN_INTERVAL_SECS as i64) as u64;

    let redactor = Redactor::new()
        .with_secret(device_code.to_string())
        .with_secret(verifier.clone());

    Ok(Session {
        base: base.to_string(),
        client_id,
        verifier,
        device_code: device_code.to_string(),
        verification_url: verification_url.to_string(),
        expires_in,
        interval,
        redactor,
    })
}

fn start_failure(status: u16, body: &str, redactor: &Redactor) -> Failure {
    let kind = match status {
        401 | 403 => Status::Unauthenticated,
        429 => Status::RateLimited,
        _ => Status::Unavailable,
    };
    let message = match kind {
        Status::Unauthenticated => {
            "the Qianwen auth service rejected the login request".to_string()
        }
        Status::RateLimited => {
            "the Qianwen auth service rate limited the login request; wait and try again"
                .to_string()
        }
        _ => format!("the Qianwen auth service returned HTTP {status}"),
    };
    let snippet = truncate(&redactor.redact(body), 160);
    Failure {
        status: kind,
        message: truncate(&format!("{message}: {snippet}"), 240),
    }
}

fn credentials(data: &Value) -> Result<Poll, Failure> {
    let entity = data
        .get("Credentials")
        .and_then(Value::as_object)
        .ok_or_else(|| unavailable("the Qianwen login completed without credentials"))?;
    let access_token = entity
        .get("AccessToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .ok_or_else(|| unavailable("the Qianwen login completed without an access token"))?;
    let expires_at = entity
        .get("ExpireTime")
        .and_then(Value::as_str)
        .and_then(|text| text.trim().parse::<Timestamp>().ok());
    let user_label = entity
        .get("User")
        .and_then(Value::as_object)
        .and_then(|user| user.get("AliyunId").or_else(|| user.get("Id")))
        .and_then(|value| match value {
            Value::String(text) => Some(text.trim().to_string()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
        .filter(|label| !label.is_empty());

    Ok(Poll::Complete(Credentials {
        access_token: access_token.to_string(),
        expires_at,
        user_label,
    }))
}

fn verifier() -> Result<String, Failure> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|error| unavailable(format!("cannot generate a PKCE verifier: {error}")))?;
    Ok(base64url(&bytes))
}

fn challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64url(&digest)
}

fn client_id() -> Result<String, Failure> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| unavailable(format!("cannot generate a client id: {error}")))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    ))
}

/// A query value with everything outside RFC 3986's unreserved set escaped.
fn query_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let value = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(value >> 18 & 63) as usize] as char);
        out.push(ALPHABET[(value >> 12 & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(value >> 6 & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(value & 63) as usize] as char);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{base64url, challenge, query_encode};

    #[test]
    fn pkce_challenge_is_the_sha256_of_the_verifier_in_base64url() {
        // RFC 7636 Appendix B's verifier and its S256 challenge.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let expected = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

        assert_eq!(challenge(verifier), expected);
    }

    #[test]
    fn base64url_has_no_padding() {
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
    }

    #[test]
    fn query_values_escape_the_reserved_characters() {
        assert_eq!(query_encode("a+b/c=d"), "a%2Bb%2Fc%3Dd");
        assert_eq!(query_encode("abc-_.~"), "abc-_.~");
    }
}
