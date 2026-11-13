//! Failure states and redaction as a process sees them.
//!
//! One account failing must not hide another one, a failed refresh must not erase
//! the last good numbers, and no diagnostic may print an identifier. Everything here
//! runs the real binary against a temporary `QUORGI_HOME` and a loopback endpoint.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

use jiff::Timestamp;
use support::{Server, fixture, fixture_text};
use tempfile::TempDir;

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(home: &Path, arguments: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_quorgi"))
        .args(arguments)
        .env("QUORGI_HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME")
        .output()
        .expect("running the quorgi binary");

    Output {
        code: output.status.code().expect("the binary exits with a code"),
        stdout: String::from_utf8(output.stdout).expect("utf8 on stdout"),
        stderr: String::from_utf8(output.stderr).expect("utf8 on stderr"),
    }
}

fn temp_home() -> TempDir {
    TempDir::new().expect("temp dir")
}

fn envelope(output: &Output) -> serde_json::Value {
    serde_json::from_str(&output.stdout).expect("json on stdout")
}

/// Two accounts, each pointed at its own loopback endpoint.
fn write_two_accounts_config(home: &Path, first_base: &str, second_base: &str) -> PathBuf {
    let credential = fixture("ok-full", "auth.json");
    let path = home.join("config.toml");
    fs::write(
        &path,
        format!(
            concat!(
                "[providers.codex]\n",
                "min_interval_secs = 0\n",
                "ttl_secs = 300\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{}\" }}\n",
                "options = {{ base_url = \"{}\" }}\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-home\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{}\" }}\n",
                "options = {{ base_url = \"{}\" }}\n",
            ),
            credential.display(),
            first_base,
            credential.display(),
            second_base
        ),
    )
    .expect("write config");
    path
}

fn write_one_account_config(home: &Path, base: &str, credential: &Path) -> PathBuf {
    let path = home.join("config.toml");
    fs::write(
        &path,
        format!(
            concat!(
                "[providers.codex]\n",
                "min_interval_secs = 0\n",
                "ttl_secs = 300\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{}\" }}\n",
                "options = {{ base_url = \"{}\" }}\n",
            ),
            credential.display(),
            base
        ),
    )
    .expect("write config");
    path
}

fn payload(exp: i64) -> String {
    format!(r#"{{"exp":{exp}}}"#)
}

/// A JWT of the real shape: three segments with `exp` in the payload.
fn synthetic_jwt(exp: i64) -> String {
    format!(
        "eyJhbGciOiJub25lIn0.{}.c2lnbmF0dXJl",
        base64url_encode(payload(exp).as_bytes())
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

// CLI-05
#[test]
fn cli_05_one_failing_account_does_not_hide_the_other() {
    let home = temp_home();
    let healthy = Server::start(fixture_text("ok-full", "usage.json"));
    let priming = Server::start(fixture_text("ok-full", "usage.json"));
    let expired = Server::with_status(401, fixture_text("auth-401-token-expired", "usage.json"));

    write_two_accounts_config(home.path(), &healthy.base_url(), &priming.base_url());
    let priming_refresh = run(home.path(), &["refresh", "--json"]);
    assert_eq!(
        priming_refresh.code, 0,
        "stderr: {}",
        priming_refresh.stderr
    );
    let primed = envelope(&priming_refresh);
    let first_observed = primed["accounts"][0]["observed_at"].clone();
    let second_observed = primed["accounts"][1]["observed_at"].clone();
    assert_eq!(primed["accounts"][1]["status"], "ok");

    // The second account's credential is unchanged; only the provider's answer is.
    write_two_accounts_config(home.path(), &healthy.base_url(), &expired.base_url());
    thread::sleep(Duration::from_millis(1_100));

    let refreshed = run(home.path(), &["refresh", "--json"]);

    assert_eq!(refreshed.code, 1, "a failing account fails the command");
    let value = envelope(&refreshed);
    let accounts = value["accounts"].as_array().expect("accounts array");
    let ids: Vec<&str> = accounts
        .iter()
        .map(|account| account["account"].as_str().expect("account id"))
        .collect();
    assert_eq!(ids, ["codex-work", "codex-home"], "config order is kept");

    assert_eq!(value["accounts"][0]["status"], "ok");
    assert_ne!(
        value["accounts"][0]["observed_at"], first_observed,
        "a success moves observed_at"
    );

    assert_eq!(value["accounts"][1]["status"], "unauthenticated");
    assert_eq!(
        value["accounts"][1]["observed_at"], second_observed,
        "a failure keeps observed_at"
    );
    assert_eq!(
        value["accounts"][1]["windows"].as_array().map(Vec::len),
        Some(2),
        "the numbers survive the failure"
    );
    assert_eq!(value["accounts"][1]["windows"][0]["used_percent"], 42.0);
    assert_eq!(
        expired.hits(),
        1,
        "a 401 stops before the reset-card detail request"
    );

    let get = run(home.path(), &["get", "--json"]);
    assert_eq!(get.code, 0, "get exits 0 even when an account failed");
    let value = envelope(&get);
    assert_eq!(value["accounts"][0]["status"], "ok");
    assert_eq!(value["accounts"][1]["status"], "unauthenticated");
    assert_eq!(value["accounts"][1]["observed_at"], second_observed);
    assert_eq!(value["accounts"][1]["windows"][0]["used_percent"], 42.0);
    assert_eq!(expired.hits(), 1, "the fresh snapshot is reused");

    let text = run(home.path(), &["get"]);
    assert_eq!(text.code, 0, "stderr: {}", text.stderr);
    assert!(healthy.hits() >= 2, "the healthy account was queried");
    let lines: Vec<&str> = text.stdout.lines().collect();
    assert_eq!(
        lines.len(),
        4,
        "one line per window per account: {:?}",
        lines
    );
    assert!(
        lines[..2]
            .iter()
            .all(|line| line.starts_with("codex-work  ")),
        "{:?}",
        &lines[..2]
    );
    assert!(
        lines[2..]
            .iter()
            .all(|line| line.starts_with("codex-home  ") && line.ends_with("auth!")),
        "the failed account keeps its numbers and is marked: {:?}",
        &lines[2..]
    );
    assert!(
        lines[2].contains("  42%  ") && lines[3].contains("  71%  "),
        "{:?}",
        &lines[2..]
    );
}

// CRD-06
#[test]
fn crd_06_an_expired_credential_keeps_the_numbers_and_the_observation_time() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    let credential = home.path().join("auth.json");
    fs::copy(fixture("ok-full", "auth.json"), &credential).expect("copy credential");
    write_one_account_config(home.path(), &server.base_url(), &credential);

    let refreshed = run(home.path(), &["refresh", "--json"]);
    assert_eq!(refreshed.code, 0, "stderr: {}", refreshed.stderr);
    assert_eq!(server.hits(), 2);
    let observed = envelope(&refreshed)["accounts"][0]["observed_at"].clone();

    // The owner's own tool would have rotated the credential; here it simply expired
    // before anyone ran it again.
    let expired = synthetic_jwt(Timestamp::now().as_second() - 60);
    fs::write(
        &credential,
        format!(r#"{{"tokens":{{"access_token":"{expired}"}}}}"#),
    )
    .expect("write an expired credential");

    let failed = run(home.path(), &["refresh", "--json"]);

    assert_eq!(failed.code, 1, "stderr: {}", failed.stderr);
    assert_eq!(server.hits(), 2, "an expired token is never sent");
    let value = envelope(&failed);
    assert_eq!(value["accounts"][0]["status"], "unauthenticated");
    assert_eq!(
        value["accounts"][0]["observed_at"], observed,
        "a failure does not move observed_at"
    );
    assert_eq!(
        value["accounts"][0]["windows"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(value["accounts"][0]["windows"][0]["used_percent"], 42.0);

    let cached = run(home.path(), &["get", "--cached-only", "--json"]);
    assert_eq!(cached.code, 0, "stderr: {}", cached.stderr);
    let value = envelope(&cached);
    assert_eq!(value["accounts"][0]["observed_at"], observed);
    assert_eq!(value["accounts"][0]["status"], "unauthenticated");
    assert_eq!(server.hits(), 2, "cached-only never requests");
}

#[test]
fn a_provider_401_is_unauthenticated_in_the_json_and_on_disk() {
    let home = temp_home();
    let server = Server::with_status(401, fixture_text("auth-401-token-expired", "usage.json"));
    write_one_account_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );

    let refreshed = run(home.path(), &["refresh", "--json"]);

    assert_eq!(refreshed.code, 1, "stderr: {}", refreshed.stderr);
    let value = envelope(&refreshed);
    assert_eq!(value["accounts"][0]["status"], "unauthenticated");
    assert!(value["accounts"][0]["error"]["message"].is_string());

    let snapshot: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.path().join("cache/snapshots/codex-work.json"))
            .expect("snapshot on disk"),
    )
    .expect("parseable snapshot");
    assert_eq!(snapshot["status"], "unauthenticated");
}

#[test]
fn verbose_diagnostics_do_not_bypass_redaction() {
    let home = temp_home();
    let server = Server::with_status(401, fixture_text("auth-401-token-expired", "usage.json"));
    write_one_account_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );

    let output = run(home.path(), &["get", "--json", "--verbose"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(
        envelope(&output)["accounts"][0]["status"],
        "unauthenticated"
    );
    assert!(
        output.stderr.contains("diag:"),
        "verbose must say something: {}",
        output.stderr
    );

    let body: serde_json::Value =
        serde_json::from_str(&fixture_text("auth-401-token-expired", "usage.json"))
            .expect("fixture json");
    let detail = &body["error"];
    let secrets = [
        "user@example.com",
        detail["authorization"]
            .as_str()
            .expect("authorization")
            .trim_start_matches("Bearer "),
        detail["cookie"].as_str().expect("cookie"),
        detail["echoed"].as_str().expect("echoed"),
    ];

    for stream in [&output.stdout, &output.stderr] {
        for secret in secrets {
            assert!(!stream.contains(secret), "{secret} leaked: {stream}");
        }
    }

    assert!(
        output.stderr.contains("[redacted-email]"),
        "the diagnostic is redacted, not skipped: {}",
        output.stderr
    );
    assert!(
        output.stdout.contains("[redacted-email]"),
        "the JSON error is redacted: {}",
        output.stdout
    );
}
