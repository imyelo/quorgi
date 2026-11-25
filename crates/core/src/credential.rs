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

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use wait_timeout::ChildExt;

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
    /// The expiry the credential source states, when it states one.
    pub expires_at: Option<Timestamp>,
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
    /// The expiry the credential source states, when it states one.
    pub expires_at: Option<Timestamp>,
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
        CredentialKind::Keychain => read_keychain(credential),
        CredentialKind::Managed => read_managed(credential, secrets_file),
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

    if let Some(expires_at) = stored.expires_at
        && expires_at <= now
    {
        return Err(Failure::unauthenticated(expired_message(
            credential,
            secrets_file,
        )));
    }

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
        expires_at: stored.expires_at,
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
        CredentialKind::Keychain => format!(
            "the keychain entry {} holds an expired access token; run the owning tool's login again",
            credential.name.as_deref().unwrap_or("<unnamed>")
        ),
        CredentialKind::Managed => format!(
            "the managed credential {} is expired; run `quorgi auth login` for the account that uses it",
            credential.name.as_deref().unwrap_or("<unnamed>")
        ),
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
        .or(file.access_token)
        .or_else(|| {
            file.token
                .and_then(|value| value.as_str().map(str::to_string))
        })
        .filter(|token| !token.trim().is_empty())
        .ok_or_else(|| {
            Failure::misconfigured(format!("credential file {path} has no access token"))
        })?;

    Ok(StoredCredential {
        access_token: Some(access_token),
        account_id: tokens
            .account_id
            .or(file.account_id)
            .filter(|id| !id.trim().is_empty()),
        expires_at: parse_expiry(tokens.expires_at.as_deref().or(file.expires_at.as_deref())),
    })
}

/// One keychain entry's value: JSON with an access token, or the token itself.
///
/// The official `qianwen` CLI writes `{access_token, expires_at, user}`; `agy` writes
/// its OAuth object through the Go keyring library, which wraps the JSON as
/// `go-keyring-base64:<base64>` under `{token:{access_token, expiry}}`. Both envelopes
/// are unwrapped here, and a raw token is accepted so a keychain entry written by
/// another tool still works. The value is never quoted in a diagnostic.
fn read_keychain(credential: &CredentialRef) -> Result<StoredCredential, Failure> {
    let (service, account) = keychain_parts(credential)?;
    let output = keychain_output(service, account)?;
    let text = String::from_utf8(output).map_err(|_| {
        Failure::misconfigured(format!(
            "keychain entry {}/{} is not valid UTF-8",
            service, account
        ))
    })?;

    parse_keychain_value(&text, credential)
}

/// The `service/account` parts of a keychain credential's name.
fn keychain_parts(credential: &CredentialRef) -> Result<(&str, &str), Failure> {
    let Some(name) = credential.name.as_deref() else {
        return Err(Failure::misconfigured(
            "keychain credential name is not configured (expected `service/account`)",
        ));
    };
    let Some((service, account)) = name.rsplit_once('/') else {
        return Err(Failure::misconfigured(format!(
            "keychain credential \"{name}\" is not `service/account`"
        )));
    };
    let service = service.trim();
    let account = account.trim();
    if service.is_empty() || account.is_empty() {
        return Err(Failure::misconfigured(format!(
            "keychain credential \"{name}\" is not `service/account`"
        )));
    }

    Ok((service, account))
}

/// A keychain reader that never blocks a refresh for more than five seconds.
///
/// The official CLI uses the same bound for its own keychain calls. A locked or
/// unresponsive keychain must become a diagnostic, not a hung `get`.
const KEYCHAIN_TIMEOUT: Duration = Duration::from_secs(5);

fn run_keychain(mut command: Command, entry: &str, platform: &str) -> Result<Vec<u8>, Failure> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| {
        Failure::misconfigured(format!(
            "cannot run the {platform} keychain reader: {}",
            error.kind()
        ))
    })?;

    let status = child.wait_timeout(KEYCHAIN_TIMEOUT).map_err(|error| {
        Failure::misconfigured(format!(
            "cannot wait for the {platform} keychain reader: {}",
            error.kind()
        ))
    })?;

    match status {
        Some(status) => {
            let mut stdout = Vec::new();
            if let Some(mut stream) = child.stdout.take() {
                let _ = stream.read_to_end(&mut stdout);
            }
            if !status.success() {
                return Err(Failure::misconfigured(format!(
                    "the keychain has no readable entry for {entry}; is the owning tool logged in?"
                )));
            }
            Ok(stdout)
        }
        None => {
            let _ = child.kill();
            let _ = child.wait();
            Err(Failure::misconfigured(format!(
                "the {platform} keychain reader did not answer within five seconds; unlock the keychain or run the owning tool's login again"
            )))
        }
    }
}

#[cfg(target_os = "macos")]
fn keychain_output(service: &str, account: &str) -> Result<Vec<u8>, Failure> {
    let mut command = Command::new("security");
    command.args(["find-generic-password", "-s", service, "-a", account, "-w"]);

    run_keychain(command, &format!("{service}/{account}"), "macOS")
}

#[cfg(target_os = "linux")]
fn keychain_output(service: &str, account: &str) -> Result<Vec<u8>, Failure> {
    let mut command = Command::new("secret-tool");
    command.args(["lookup", "service", service, "account", account]);

    run_keychain(command, &format!("{service}/{account}"), "Linux")
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn keychain_output(_service: &str, _account: &str) -> Result<Vec<u8>, Failure> {
    Err(Failure::misconfigured(
        "keychain credentials are not supported on this platform; use kind = \"managed\"",
    ))
}

/// The prefix the Go keyring library puts in front of a base64-encoded value.
const GO_KEYRING_PREFIX: &str = "go-keyring-base64:";

/// The JSON inside a Go keyring wrapper, when the value carries one.
///
/// A malformed wrapper is reported by the entry's name, never by any part of its value.
fn unwrap_go_keyring(text: &str, credential: &CredentialRef) -> Result<Option<String>, Failure> {
    let Some(encoded) = text.strip_prefix(GO_KEYRING_PREFIX) else {
        return Ok(None);
    };

    let unreadable = || {
        Failure::misconfigured(format!(
            "the keychain entry {} is not a readable go-keyring value",
            credential.name.as_deref().unwrap_or("<unnamed>")
        ))
    };

    let bytes = base64_decode(encoded.trim()).ok_or_else(unreadable)?;
    let decoded = String::from_utf8(bytes).map_err(|_| unreadable())?;

    Ok(Some(decoded))
}

/// A keychain value as a credential: JSON with `access_token`, or the raw token.
fn parse_keychain_value(
    text: &str,
    credential: &CredentialRef,
) -> Result<StoredCredential, Failure> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Failure::misconfigured(
            "the keychain entry is empty; is the owning tool logged in?",
        ));
    }

    let decoded = unwrap_go_keyring(text, credential)?;
    let text = decoded.as_deref().unwrap_or(text);

    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Ok(StoredCredential {
            access_token: Some(text.to_string()),
            account_id: None,
            expires_at: None,
        });
    };

    let access_token = value
        .get("access_token")
        .or_else(|| {
            value
                .get("tokens")
                .and_then(|tokens| tokens.get("access_token"))
        })
        .or_else(|| {
            value
                .get("token")
                .and_then(|token| token.get("access_token"))
        })
        .and_then(scalar_text)
        .filter(|token| !token.trim().is_empty())
        .ok_or_else(|| {
            Failure::misconfigured(format!(
                "the keychain entry {} holds no access token",
                credential.name.as_deref().unwrap_or("<unnamed>")
            ))
        })?;

    let expires_at = value
        .get("expires_at")
        .or_else(|| {
            value
                .get("tokens")
                .and_then(|tokens| tokens.get("expires_at"))
        })
        .or_else(|| value.get("token").and_then(|token| token.get("expiry")))
        .and_then(scalar_text);
    let account_id = value
        .get("account_id")
        .or_else(|| {
            value
                .get("tokens")
                .and_then(|tokens| tokens.get("account_id"))
        })
        .or_else(|| value.get("user").and_then(|user| user.get("aliyunId")))
        .or_else(|| value.get("user").and_then(|user| user.get("id")))
        .and_then(scalar_text)
        .filter(|id| !id.trim().is_empty());

    Ok(StoredCredential {
        access_token: Some(access_token),
        account_id,
        expires_at: parse_expiry(expires_at.as_deref()),
    })
}

/// A managed credential: the file quorgi writes after its own login.
///
/// The file lives beside `secrets.toml`, under `credentials/<name>.json`, and is
/// created with mode 0600. Its `expires_at` is judged by [`resolve`], so an expired
/// managed credential never becomes a request.
fn read_managed(
    credential: &CredentialRef,
    secrets_file: &Path,
) -> Result<StoredCredential, Failure> {
    let path = managed_path(credential, secrets_file)?;
    let text = std::fs::read_to_string(&path).map_err(|error| {
        Failure::misconfigured(format!(
            "cannot read managed credential {}: {}",
            path.display(),
            error.kind()
        ))
    })?;

    let file: ManagedFile = serde_json::from_str(&text).map_err(|_| {
        Failure::misconfigured(format!(
            "cannot parse managed credential {}",
            path.display()
        ))
    })?;

    let access_token = file
        .access_token
        .filter(|token| !token.trim().is_empty())
        .ok_or_else(|| {
            Failure::misconfigured(format!(
                "managed credential {} has no access token",
                path.display()
            ))
        })?;

    Ok(StoredCredential {
        access_token: Some(access_token),
        account_id: file
            .account_id
            .or_else(|| file.user.as_ref().and_then(user_id)),
        expires_at: parse_expiry(file.expires_at.as_deref()),
    })
}

/// The path of a managed credential, checked so a name cannot escape its directory.
///
/// Public because the login command and a diagnosis both need to name the file.
pub fn managed_path(credential: &CredentialRef, secrets_file: &Path) -> Result<PathBuf, Failure> {
    let name = credential
        .name
        .as_deref()
        .ok_or_else(|| Failure::misconfigured("managed credential name is not configured"))?;
    validate_managed_name(name)?;

    let directory = secrets_file
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(directory.join("credentials").join(format!("{name}.json")))
}

fn validate_managed_name(name: &str) -> Result<(), Failure> {
    let name = name.trim();
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.starts_with('.')
        || name.contains('/')
        || name.contains('\\')
    {
        return Err(Failure::misconfigured(format!(
            "managed credential name \"{name}\" must be one file-name component"
        )));
    }
    Ok(())
}

/// Writes a managed credential for `name`, atomically and readable by its owner only.
///
/// The login command is the only caller. It never writes a token it did not obtain
/// itself; core still never refreshes a credential another tool owns (ADR-0001).
pub fn write_managed(
    secrets_file: &Path,
    name: &str,
    access_token: &str,
    expires_at: Option<Timestamp>,
    account_id: Option<&str>,
) -> Result<PathBuf, Failure> {
    validate_managed_name(name)?;
    let directory = secrets_file
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("credentials");

    std::fs::create_dir_all(&directory).map_err(|error| {
        Failure::misconfigured(format!(
            "cannot create the managed credential directory {}: {}",
            directory.display(),
            error.kind()
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700));
    }

    let mut object = serde_json::Map::new();
    object.insert(
        "access_token".to_string(),
        serde_json::Value::String(access_token.to_string()),
    );
    if let Some(expires_at) = expires_at {
        object.insert(
            "expires_at".to_string(),
            serde_json::Value::String(expires_at.to_string()),
        );
    }
    if let Some(account_id) = account_id.filter(|id| !id.trim().is_empty()) {
        object.insert(
            "account_id".to_string(),
            serde_json::Value::String(account_id.to_string()),
        );
    }
    let text = serde_json::to_string_pretty(&serde_json::Value::Object(object))
        .expect("a managed credential is serialisable");

    let file_name = format!("{name}.json");
    crate::atomic::write_private(&directory, &file_name, text.as_bytes()).map_err(|error| {
        Failure::misconfigured(format!(
            "cannot write managed credential {}: {}",
            directory.join(&file_name).display(),
            error.kind()
        ))
    })?;

    Ok(directory.join(file_name))
}

fn parse_expiry(text: Option<&str>) -> Option<Timestamp> {
    text.map(str::trim)
        .filter(|text| !text.is_empty())
        .and_then(|text| text.parse().ok())
}

fn scalar_text(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(text) => Some(text.trim().to_string()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn user_id(value: &serde_json::Value) -> Option<String> {
    value
        .get("aliyunId")
        .or_else(|| value.get("id"))
        .and_then(scalar_text)
        .filter(|id| !id.trim().is_empty())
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
        expires_at: None,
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
        expires_at: None,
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
    /// The qianwen CLI's plaintext fallback writes the token at the root.
    access_token: Option<String>,
    /// Some tools spell the same credential `token`: pen.dev's session file is
    /// `{email, token, lastOnlineAt}`. Read as a value so that a file carrying an
    /// object or a number under that name still parses — only a string is a token.
    token: Option<serde_json::Value>,
    account_id: Option<String>,
    expires_at: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct AuthTokens {
    access_token: Option<String>,
    account_id: Option<String>,
    expires_at: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ManagedFile {
    access_token: Option<String>,
    expires_at: Option<String>,
    account_id: Option<String>,
    user: Option<serde_json::Value>,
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

    let decoded = base64_decode(payload)?;
    let value: serde_json::Value = serde_json::from_slice(&decoded).ok()?;
    value.get("exp")?.as_i64()
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut accumulator = 0u32;
    let mut bits = 0u32;
    let mut out = Vec::with_capacity(input.len() * 3 / 4);

    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            // Both alphabets: a JWT payload is base64url, and the Go keyring wraps its
            // value as standard base64.
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            b'=' | b'\n' | b'\r' => continue,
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
    use super::{base64_decode, expiry, jwt_expired, parse_keychain_value, read};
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
            base64_decode(&base64url_encode(b"{\"exp\":123}")),
            Some(b"{\"exp\":123}".to_vec())
        );
    }
    #[test]
    fn a_keychain_json_value_carries_the_token_and_its_expiry() {
        let credential = CredentialRef {
            kind: CredentialKind::Keychain,
            name: Some("qianwen-cli/cli_credentials".to_string()),
        };
        let value = r#"{"access_token":"keychain-token","expires_at":"2026-12-01T00:00:00Z","user":{"aliyunId":"user-1"}}"#;

        let stored = parse_keychain_value(value, &credential).expect("the JSON reads");

        assert_eq!(stored.access_token.as_deref(), Some("keychain-token"));
        assert_eq!(stored.account_id.as_deref(), Some("user-1"));
        assert_eq!(
            stored.expires_at,
            Some("2026-12-01T00:00:00Z".parse().expect("timestamp"))
        );
    }

    #[test]
    fn a_go_keyring_value_carries_the_token_inside_its_envelope() {
        let credential = CredentialRef {
            kind: CredentialKind::Keychain,
            name: Some("gemini/antigravity".to_string()),
        };
        let json = r#"{"token":{"access_token":"oauth-token","refresh_token":"refresh","expiry":"2026-11-25T21:20:41Z"},"auth_method":"consumer"}"#;
        let value = format!("go-keyring-base64:{}", base64url_encode(json.as_bytes()));

        let stored = parse_keychain_value(&value, &credential).expect("the envelope reads");

        assert_eq!(stored.access_token.as_deref(), Some("oauth-token"));
        assert_eq!(
            stored.expires_at,
            Some("2026-11-25T21:20:41Z".parse().expect("timestamp"))
        );
    }

    #[test]
    fn a_broken_go_keyring_envelope_is_misconfigured() {
        let credential = CredentialRef {
            kind: CredentialKind::Keychain,
            name: Some("gemini/antigravity".to_string()),
        };

        let failure = parse_keychain_value("go-keyring-base64:not base64!", &credential)
            .expect_err("an unreadable envelope");

        assert_eq!(failure.status, crate::domain::Status::Misconfigured);
        assert!(
            failure.message.contains("gemini/antigravity"),
            "the entry is named: {}",
            failure.message
        );
    }

    #[test]
    fn a_raw_keychain_value_is_the_token() {
        let credential = CredentialRef {
            kind: CredentialKind::Keychain,
            name: Some("some-tool/default".to_string()),
        };

        let stored = parse_keychain_value("raw-token\n", &credential).expect("raw values read");

        assert_eq!(stored.access_token.as_deref(), Some("raw-token"));
        assert_eq!(stored.expires_at, None);
    }

    #[test]
    fn a_keychain_json_without_a_token_is_misconfigured() {
        let credential = CredentialRef {
            kind: CredentialKind::Keychain,
            name: Some("qianwen-cli/cli_credentials".to_string()),
        };

        let failure = parse_keychain_value(r#"{"expires_at":"2026-12-01T00:00:00Z"}"#, &credential)
            .expect_err("no token");

        assert_eq!(failure.status, crate::domain::Status::Misconfigured);
        assert!(
            failure.message.contains("no access token"),
            "{}",
            failure.message
        );
    }
}
