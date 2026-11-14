//! Reading a credential, never writing one.
//!
//! Credentials are read, never written: quorgi does not refresh tokens, because a
//! second client rotating them can invalidate the owner's copy (ADR-0001).
//!
//! Resolution lives here rather than in an adapter, so exactly one place reads a
//! credential file, one environment variable or the project's own secret store. An
//! adapter is handed the token it should send; it never touches the source.
//!
//! Every diagnostic may name the path a credential was expected at, because that is
//! what makes a failure fixable (C24). No diagnostic quotes a value or any other part
//! of a file's content.

use std::path::Path;

use jiff::Timestamp;
use serde::Deserialize;
use toml_edit::Document;

use crate::domain::{CredentialKind, CredentialRef, Failure};

/// What an adapter receives: the token to send, if the account has one, and the
/// account id it names, if any.
///
/// A missing token is not an error here: `kind = "none"` is a legitimate credential for
/// a provider that takes none (a loopback service), and only the adapter knows whether
/// it needs one. An adapter that does need a token says so itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCredential {
    pub access_token: Option<String>,
    pub account_id: Option<String>,
}

/// Resolves one account's credential at `now`.
///
/// `secrets_file` is the path the CLI already computed; it is only opened for
/// `kind = "secret"`, and only ever read.
pub fn resolve(
    credential: &CredentialRef,
    secrets_file: &Path,
    now: Timestamp,
) -> Result<ResolvedCredential, Failure> {
    match credential.kind {
        CredentialKind::File => resolve_file(credential, now),
        CredentialKind::Env => resolve_env(credential, now),
        CredentialKind::Secret => resolve_secret(credential, secrets_file, now),
        CredentialKind::None => Ok(ResolvedCredential {
            access_token: None,
            account_id: None,
        }),
    }
}

fn resolve_file(credential: &CredentialRef, now: Timestamp) -> Result<ResolvedCredential, Failure> {
    let Some(path) = credential.name.as_deref() else {
        return Err(Failure::misconfigured("credential file is not configured"));
    };

    let text = std::fs::read_to_string(path).map_err(|error| {
        Failure::misconfigured(format!(
            "cannot read credential file {path}: {}",
            error.kind()
        ))
    })?;

    let file: AuthFile = serde_json::from_str(&text)
        .map_err(|_| Failure::misconfigured(format!("cannot parse credential file {path}")))?;

    let tokens = file.tokens.unwrap_or_default();
    let access_token = tokens
        .access_token
        .filter(|token| !token.trim().is_empty())
        .ok_or_else(|| {
            Failure::misconfigured(format!("credential file {path} has no access token"))
        })?;

    if jwt_expired(&access_token, now) {
        return Err(Failure::unauthenticated(format!(
            "access token in {path} is expired"
        )));
    }

    Ok(ResolvedCredential {
        access_token: Some(access_token),
        account_id: tokens.account_id.filter(|id| !id.trim().is_empty()),
    })
}

fn resolve_env(credential: &CredentialRef, now: Timestamp) -> Result<ResolvedCredential, Failure> {
    let Some(name) = credential.name.as_deref() else {
        return Err(Failure::misconfigured(
            "credential environment variable is not configured",
        ));
    };

    let access_token = std::env::var(name)
        .ok()
        .filter(|token| !token.trim().is_empty())
        // The variable's name stays out of the message: only a path is allowed to
        // appear in a diagnostic (C24), and the config already says which variable
        // this account reads.
        .ok_or_else(|| Failure::misconfigured("credential environment variable is not set"))?;

    if jwt_expired(&access_token, now) {
        return Err(Failure::unauthenticated(
            "access token from the environment is expired",
        ));
    }

    Ok(ResolvedCredential {
        access_token: Some(access_token),
        account_id: None,
    })
}

/// A value from the project's own store: `secrets.toml`, a table of name → token.
///
/// The file is never created and never written. A missing file, a missing key or an
/// empty value all mean the same thing to a user: this account cannot be used, and
/// the path says where to fix it.
fn resolve_secret(
    credential: &CredentialRef,
    secrets_file: &Path,
    now: Timestamp,
) -> Result<ResolvedCredential, Failure> {
    let Some(name) = credential.name.as_deref() else {
        return Err(Failure::misconfigured(
            "credential secret name is not configured",
        ));
    };

    let access_token = secret_value(secrets_file, name)?;
    if jwt_expired(&access_token, now) {
        return Err(Failure::unauthenticated(format!(
            "access token in {} is expired",
            secrets_file.display()
        )));
    }

    Ok(ResolvedCredential {
        access_token: Some(access_token),
        account_id: None,
    })
}

fn secret_value(secrets_file: &Path, name: &str) -> Result<String, Failure> {
    let path = secrets_file.display();
    let text = std::fs::read_to_string(secrets_file)
        .map_err(|_| Failure::misconfigured(format!("cannot read secret store {path}")))?;

    let document: Document<String> = Document::parse(text)
        .map_err(|_| Failure::misconfigured(format!("cannot parse secret store {path}")))?;

    document
        .as_table()
        .get(name)
        .and_then(toml_edit::Item::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            Failure::misconfigured(format!(
                "secret store {path} has no value for this account's key"
            ))
        })
}

/// The documented OAuth credential file, with only the fields this slice reads.
///
/// Codex writes its token set under `tokens`; the shape is the convention the OpenAI
/// CLIs share, so a second provider that reads the same file needs no new resolver.
#[derive(Debug, Default, Deserialize)]
struct AuthFile {
    tokens: Option<AuthTokens>,
}

#[derive(Debug, Default, Deserialize)]
struct AuthTokens {
    access_token: Option<String>,
    account_id: Option<String>,
}

/// An expired JWT is `unauthenticated`; anything that is not a JWT cannot be judged.
///
/// Nothing is refreshed and nothing is written: expiry only decides what the snapshot
/// says about the credential.
pub fn jwt_expired(token: &str, now: Timestamp) -> bool {
    jwt_expiry(token).is_some_and(|expiry| expiry <= now.as_second())
}

fn jwt_expiry(token: &str) -> Option<i64> {
    let mut parts = token.split('.');
    let (header, payload, signature) = (parts.next()?, parts.next()?, parts.next()?);
    if header.is_empty() || signature.is_empty() || parts.next().is_some() {
        return None;
    }

    let decoded = base64url_decode(payload)?;
    let value: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    value.get("exp")?.as_i64()
}

fn base64url_decode(input: &str) -> Option<Vec<u8>> {
    let mut accumulator = 0u32;
    let mut bits = 0u32;
    let mut out = Vec::with_capacity(input.len() * 3 / 4);

    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            b'=' => continue,
            _ => return None,
        } as u32;

        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((accumulator >> bits) as u8);
        }
    }

    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{base64url_decode, jwt_expired};
    use jiff::Timestamp;

    fn now() -> Timestamp {
        "2026-11-13T00:00:00Z".parse().expect("timestamp")
    }

    #[test]
    fn an_expired_jwt_is_detected() {
        let token = synthetic_jwt(1_700_000_000);

        assert!(jwt_expired(&token, now()));
        assert!(!jwt_expired("redacted-access-token", now()));
    }

    fn synthetic_jwt(exp: i64) -> String {
        let payload = format!("{{\"exp\":{exp}}}");
        format!(
            "eyJhbGciOiJub25lIn0.{}.signature",
            base64url_encode(payload.as_bytes())
        )
    }

    fn base64url_encode(bytes: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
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

    #[test]
    fn base64url_round_trips() {
        assert_eq!(
            base64url_decode(&base64url_encode(b"{\"exp\":123}")),
            Some(b"{\"exp\":123}".to_vec())
        );
    }
}
