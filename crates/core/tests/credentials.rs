//! Credential resolution: every kind, in one place, with no adapter involved.
//!
//! Every case here is a credential that cannot be used. The point of each assertion is
//! what the user is told: the path (needed to fix it, C24), never a value or any other
//! part of a file's content.

use std::path::Path;

use jiff::Timestamp;
use quorgi_core::credential::{ResolvedCredential, managed_path, read, resolve, write_managed};
use quorgi_core::domain::{CredentialKind, CredentialRef, Failure, Status};
use tempfile::TempDir;

fn now() -> Timestamp {
    "2026-11-13T00:00:00Z".parse().expect("timestamp")
}

fn secrets_file(directory: &TempDir, body: &str) -> std::path::PathBuf {
    let path = directory.path().join("secrets.toml");
    std::fs::write(&path, body).expect("write secret store");
    path
}

fn secret(name: &str) -> CredentialRef {
    CredentialRef {
        kind: CredentialKind::Secret,
        name: Some(name.to_string()),
    }
}

/// The type of every failure a credential can produce, so a case can assert on it.
fn failure(credential: &CredentialRef, secrets: &Path) -> Failure {
    resolve(credential, secrets, now()).expect_err("the credential must not resolve")
}

#[test]
fn a_secret_key_resolves_to_its_token() {
    let directory = TempDir::new().expect("temp dir");
    let path = secrets_file(&directory, "codex-work = \"redacted-access-token\"\n");

    let resolved = resolve(&secret("codex-work"), &path, now()).expect("the secret resolves");

    assert_eq!(
        resolved,
        ResolvedCredential {
            access_token: Some("redacted-access-token".to_string()),
            account_id: None,
            expires_at: None,
        },
        "a secret is a token, and names no account"
    );
}

#[test]
fn a_missing_secret_store_is_misconfigured_and_names_the_path() {
    let directory = TempDir::new().expect("temp dir");
    let path = directory.path().join("secrets.toml");
    assert!(
        !path.exists(),
        "the store must not be created by reading it"
    );

    let failure = failure(&secret("codex-work"), &path);

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(
        failure.message.contains(&path.display().to_string()),
        "the path is what makes this fixable: {}",
        failure.message
    );
    assert!(
        !path.exists(),
        "resolution is read-only: it never creates the secret store"
    );
}

#[test]
fn a_missing_secret_key_is_misconfigured_and_names_the_path() {
    let directory = TempDir::new().expect("temp dir");
    let path = secrets_file(&directory, "another-account = \"redacted-access-token\"\n");

    let failure = failure(&secret("codex-work"), &path);

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(
        failure.message.contains(&path.display().to_string()),
        "{}",
        failure.message
    );
    assert!(
        !failure.message.contains("codex-work"),
        "the key name is not printed: {}",
        failure.message
    );
    assert!(
        !failure.message.contains("redacted-access-token"),
        "no other account's value is printed: {}",
        failure.message
    );
}

#[test]
fn an_empty_secret_value_is_misconfigured() {
    let directory = TempDir::new().expect("temp dir");
    let path = secrets_file(&directory, "codex-work = \"   \"\n");

    let failure = failure(&secret("codex-work"), &path);

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(
        failure.message.contains(&path.display().to_string()),
        "{}",
        failure.message
    );
}

#[test]
fn an_expired_secret_token_is_unauthenticated_and_names_the_path() {
    let directory = TempDir::new().expect("temp dir");
    let expired = synthetic_jwt(now().as_second() - 60);
    let path = secrets_file(&directory, &format!("codex-work = \"{expired}\"\n"));

    let failure = failure(&secret("codex-work"), &path);

    assert_eq!(failure.status, Status::Unauthenticated);
    assert!(
        failure.message.contains(&path.display().to_string()),
        "{}",
        failure.message
    );
    assert!(!failure.message.contains(&expired), "{}", failure.message);
}

#[test]
fn an_environment_variable_that_is_not_set_is_misconfigured() {
    let credential = CredentialRef {
        kind: CredentialKind::Env,
        name: Some("QUORGI_TEST_UNSET_CREDENTIAL".to_string()),
    };

    let failure = failure(
        &credential,
        Path::new("/nonexistent/quorgi-test-secrets.toml"),
    );

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(
        !failure.message.contains("QUORGI_TEST_UNSET_CREDENTIAL"),
        "a variable name is not printed, only a path: {}",
        failure.message
    );
}

#[test]
fn an_absent_credential_resolves_to_no_token() {
    // `kind = "none"` belongs to providers that take no credential; only the adapter
    // knows whether that is acceptable, so resolution must not decide it.
    let credential = CredentialRef {
        kind: CredentialKind::None,
        name: None,
    };

    let resolved = resolve(
        &credential,
        Path::new("/nonexistent/quorgi-test-secrets.toml"),
        Timestamp::from_second(0).unwrap(),
    )
    .expect("none resolves");

    assert_eq!(resolved.access_token, None);
    assert_eq!(resolved.account_id, None);
}

/// A JWT of the real shape: three segments with `exp` in the payload.
fn synthetic_jwt(exp: i64) -> String {
    let payload = format!("{{\"exp\":{exp}}}");
    format!(
        "eyJhbGciOiJub25lIn0.{}.c2lnbmF0dXJl",
        base64url_encode(payload.as_bytes())
    )
}

fn base64url_encode(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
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
fn a_managed_credential_round_trips_and_expires() {
    let directory = TempDir::new().expect("temp dir");
    let secrets = directory.path().join("secrets.toml");
    let expires_at: Timestamp = "2026-12-01T00:00:00Z".parse().expect("timestamp");

    let path = write_managed(
        &secrets,
        "qianwen-personal",
        "managed-access-token",
        Some(expires_at),
        Some("user-1"),
    )
    .expect("the managed credential writes");
    assert_eq!(
        path,
        directory
            .path()
            .join("credentials")
            .join("qianwen-personal.json")
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "the token file is readable by its owner only");
    }

    let credential = CredentialRef {
        kind: CredentialKind::Managed,
        name: Some("qianwen-personal".to_string()),
    };
    let stored = read(&credential, &secrets).expect("the managed credential reads");
    assert_eq!(stored.access_token.as_deref(), Some("managed-access-token"));
    assert_eq!(stored.account_id.as_deref(), Some("user-1"));
    assert_eq!(stored.expires_at, Some(expires_at));

    let before = "2026-11-30T00:00:00Z".parse().expect("timestamp");
    let resolved = resolve(&credential, &secrets, before).expect("not expired yet");
    assert_eq!(resolved.expires_at, Some(expires_at));

    let after: Timestamp = "2026-12-02T00:00:00Z".parse().expect("timestamp");
    let failure = resolve(&credential, &secrets, after).expect_err("expired");
    assert_eq!(failure.status, quorgi_core::domain::Status::Unauthenticated);
    assert!(
        failure.message.contains("quorgi auth login"),
        "{}",
        failure.message
    );
}

#[test]
fn a_managed_name_cannot_escape_its_directory() {
    let directory = TempDir::new().expect("temp dir");
    let secrets = directory.path().join("secrets.toml");

    for name in ["../qianwen", "a/b", ".hidden", "..", "."] {
        let credential = CredentialRef {
            kind: CredentialKind::Managed,
            name: Some(name.to_string()),
        };
        assert!(
            managed_path(&credential, &secrets).is_err(),
            "{name} must not be a managed credential name"
        );
    }
}

#[test]
fn a_plaintext_cli_file_carries_a_root_access_token_and_expiry() {
    let directory = TempDir::new().expect("temp dir");
    let path = directory.path().join("credentials");
    std::fs::write(
        &path,
        r#"{"access_token":"plaintext-token","expires_at":"2026-12-01T00:00:00Z","user":{"aliyunId":"user-1"}}"#,
    )
    .expect("write the CLI's plaintext fallback");

    let credential = CredentialRef {
        kind: CredentialKind::File,
        name: Some(path.display().to_string()),
    };
    let stored = read(&credential, Path::new("/nonexistent/secrets.toml")).expect("reads");

    assert_eq!(stored.access_token.as_deref(), Some("plaintext-token"));
    assert_eq!(
        stored.expires_at,
        Some("2026-12-01T00:00:00Z".parse().expect("timestamp"))
    );
}

#[test]
fn a_session_file_that_spells_the_token_without_the_underscore_resolves() {
    // pen.dev writes `{email, token, lastOnlineAt}`; the field is the same credential a
    // root `access_token` states, spelled the way its own client spells it.
    let directory = TempDir::new().expect("temp dir");
    let path = directory.path().join("session-desktop.json");
    std::fs::write(
        &path,
        r#"{"email":"someone@example.com","token":"pen-session-token","lastOnlineAt":0}"#,
    )
    .expect("write a session file");

    let credential = CredentialRef {
        kind: CredentialKind::File,
        name: Some(path.display().to_string()),
    };
    let stored = read(&credential, Path::new("/nonexistent/secrets.toml")).expect("reads");

    assert_eq!(stored.access_token.as_deref(), Some("pen-session-token"));
    assert_eq!(
        stored.expires_at, None,
        "an opaque session states no expiry"
    );
}

#[test]
fn a_token_set_under_tokens_wins_over_a_root_token() {
    // An OAuth file carries both spellings only by accident; the nested set is the
    // documented shape and stays the one that answers.
    let directory = TempDir::new().expect("temp dir");
    let path = directory.path().join("auth.json");
    std::fs::write(
        &path,
        r#"{"tokens":{"access_token":"nested-token"},"token":"root-token"}"#,
    )
    .expect("write an OAuth file");

    let credential = CredentialRef {
        kind: CredentialKind::File,
        name: Some(path.display().to_string()),
    };
    let stored = read(&credential, Path::new("/nonexistent/secrets.toml")).expect("reads");

    assert_eq!(stored.access_token.as_deref(), Some("nested-token"));
}

#[test]
fn a_token_field_that_is_not_a_string_is_ignored_rather_than_fatal() {
    // The field is read from many tools' files; one that happens to keep an object
    // there must not cost the file its readable credential.
    let directory = TempDir::new().expect("temp dir");
    let path = directory.path().join("mixed.json");
    std::fs::write(
        &path,
        r#"{"access_token":"plain-token","token":{"kind":"not-a-token"}}"#,
    )
    .expect("write a file with both spellings");

    let credential = CredentialRef {
        kind: CredentialKind::File,
        name: Some(path.display().to_string()),
    };
    let stored = read(&credential, Path::new("/nonexistent/secrets.toml")).expect("reads");
    assert_eq!(stored.access_token.as_deref(), Some("plain-token"));

    // With nothing else to read, the file still parses: the complaint is the missing
    // token, not an unreadable file.
    std::fs::write(&path, r#"{"token":123}"#).expect("rewrite the file");
    let failure = failure(&credential, Path::new("/nonexistent/secrets.toml"));
    assert_eq!(failure.status, Status::Misconfigured);
    assert!(
        failure.message.contains("has no access token"),
        "{}",
        failure.message
    );
}
