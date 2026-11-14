//! Reading a credential, never writing one.
//!
//! Credentials are read, never written: quorgi does not refresh tokens, because a
//! second client rotating them can invalidate the owner's copy (ADR-0001).
//!
//! Resolution lives here rather than in an adapter, so exactly one place reads a
//! credential file, one environment variable or the project's own secret store. An
//! adapter is handed the token it should send; it never touches the source.
//!
//! Reading and judging are separate: [`read`] returns what a source holds, and
//! [`resolve`] adds the expiry rule. A refresh only needs the second; a diagnosis
//! needs both, because "this token expired at 14:02" requires the token that
//! resolution refuses to hand out.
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

/// What one credential source holds, before expiry is judged.
///
/// [`resolve`] turns this into a credential a refresh may use or into the failure that
/// explains why it may not. `doctor` reads the same source without the expiry gate:
/// describing *when* a token expired needs the token that an expired resolution
/// deliberately refuses to return.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoredCredential {
    pub access_token: Option<String>,
    pub account_id: Option<String>,
}

/// Reads one account's credential source without judging expiry.
///
/// Every error here is `misconfigured`: the source is absent, unreadable, unparseable
/// or holds no token. That is the same set of problems [`resolve`] reports, and the
/// same wording, so a diagnostic can name the source once and both callers agree.
pub fn read(credential: &CredentialRef, secrets_file: &Path) -> Result<StoredCredential, Failure> {
    match credential.kind {
        CredentialKind::File => read_file(credential),
        CredentialKind::Env => read_env(credential),
        CredentialKind::Secret => read_secret(credential, secrets_file),
        CredentialKind::None => Ok(StoredCredential::default()),
    }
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
    let stored = read(credential, secrets_file)?;

    if let Some(token) = stored.access_token.as_deref()
        && jwt_expired(token, now)
    {
        return Err(Failure::unauthenticated(expired_message(
            credential,
            secrets_file,
        )));
    }

    Ok(ResolvedCredential {
        access_token: stored.access_token,
        account_id: stored.account_id,
    })
}

/// The one sentence an expired token earns, naming the source that holds it.
fn expired_message(credential: &CredentialRef, secrets_file: &Path) -> String {
    match credential.kind {
        CredentialKind::File => match credential.name.as_deref() {
            Some(path) => format!("access token in {path} is expired"),
            None => "access token is expired".to_string(),
        },
        CredentialKind::Env => "access token from the environment is expired".to_string(),
        CredentialKind::Secret => {
            format!("access token in {} is expired", secrets_file.display())
        }
        CredentialKind::None => "access token is expired".to_string(),
    }
}

fn read_file(credential: &CredentialRef) -> Result<StoredCredential, Failure> {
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

    Ok(StoredCredential {
        access_token: Some(access_token),
        account_id: tokens.account_id.filter(|id| !id.trim().is_empty()),
    })
}

fn read_env(credential: &CredentialRef) -> Result<StoredCredential, Failure> {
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

    Ok(StoredCredential {
        access_token: Some(access_token),
        account_id: None,
    })
}

/// A value from the project's own store: `secrets.toml`, a table of name → token.
///
/// The file is never created and never written. A missing file, a missing key or an
/// empty value all mean the same thing to a user: this account cannot be used, and
/// the path says where to fix it.
fn read_secret(
    credential: &CredentialRef,
    secrets_file: &Path,
) -> Result<StoredCredential, Failure> {
    let Some(name) = credential.name.as_deref() else {
        return Err(Failure::misconfigured(
            "credential secret name is not configured",
        ));
    };

    Ok(StoredCredential {
        access_token: Some(secret_value(secrets_file, name)?),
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

/// When a JWT-shaped token expires; `None` when the token is not a JWT.
///
/// This reads the token's own claim and nothing else: no signature is checked, no
/// clock is compared. A diagnostic uses it to say *when* a refusal happens, while
/// [`jwt_expired`] decides *whether* it does.
pub fn expiry(token: &str) -> Option<Timestamp> {
    Timestamp::from_second(jwt_expiry(token)?).ok()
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
    use super::{base64url_decode, expiry, jwt_expired, read};
    use crate::domain::{CredentialKind, CredentialRef};
    use jiff::Timestamp;

    fn now() -> Timestamp {
        "2026-11-13T00:00:00Z".parse().expect("timestamp")
    }

    #[test]
    fn an_expired_jwt_is_detected() {
        let token = synthetic_jwt(1_700_000_000);

        assert!(jwt_expired(&token, now()));
        assert!(!jwt_expired("redacted-access-token", now()));
        assert_eq!(
            expiry(&token),
            Some(Timestamp::from_second(1_700_000_000).expect("timestamp"))
        );
        assert_eq!(expiry("redacted-access-token"), None);
    }

    /// The split between reading and resolving is what lets a diagnosis name the
    /// moment an expired token stopped working: the token is still readable, it is
    /// only unusable.
    #[test]
    fn an_expired_token_can_still_be_read_for_its_expiry() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let secrets = home.path().join("secrets.toml");
        let token = synthetic_jwt(1_700_000_000);
        std::fs::write(&secrets, format!("token = \"{token}\"\n")).expect("write secrets");
        let credential = CredentialRef {
            kind: CredentialKind::Secret,
            name: Some("token".to_string()),
        };

        let stored = read(&credential, &secrets).expect("the source reads");
        assert_eq!(stored.access_token.as_deref(), Some(token.as_str()));

        let resolved = super::resolve(&credential, &secrets, now()).expect_err("expired");
        assert_eq!(resolved.status, crate::domain::Status::Unauthenticated);
        assert!(
            resolved.message.contains("is expired"),
            "{}",
            resolved.message
        );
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
