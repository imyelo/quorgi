//! `quorgi refresh` and the roundtrip through the snapshot store.
//!
//! The endpoint is loopback and the fixtures are synthetic, so no test reaches a
//! real provider and no test reads a real credential.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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

fn write_codex_config(home: &Path, base_url: &str, credential: &Path) -> PathBuf {
    let path = home.join("config.toml");
    fs::write(
        &path,
        format!(
            concat!(
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{}\" }}\n",
                "options = {{ base_url = \"{}\" }}\n",
            ),
            credential.display(),
            base_url
        ),
    )
    .expect("write config");
    path
}

fn envelope(output: &Output) -> serde_json::Value {
    serde_json::from_str(&output.stdout).expect("json on stdout")
}

#[test]
fn refresh_then_cached_get_reads_the_same_snapshot_without_another_request() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_codex_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );

    let refreshed = run(home.path(), &["refresh", "--json"]);
    assert_eq!(refreshed.code, 0, "stderr: {}", refreshed.stderr);
    assert_eq!(
        server.hits(),
        2,
        "one refresh is two requests: usage and reset-card detail"
    );

    let value = envelope(&refreshed);
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["accounts"][0]["status"], "ok");
    assert_eq!(
        value["accounts"][0]["windows"].as_array().map(Vec::len),
        Some(2)
    );
    let observed_at = value["accounts"][0]["observed_at"].clone();
    assert!(observed_at.is_string(), "{observed_at}");

    let snapshot_path = home.path().join("cache/snapshots/codex-work.json");
    let snapshot: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&snapshot_path).expect("snapshot on disk"))
            .expect("parseable snapshot");
    assert_eq!(snapshot["observed_at"], observed_at);

    let entries: Vec<String> = fs::read_dir(home.path().join("cache/snapshots"))
        .expect("snapshots dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(entries, ["codex-work.json"], "no temporary file remains");

    let cached = run(home.path(), &["get", "--cached-only", "--json"]);
    assert_eq!(cached.code, 0, "stderr: {}", cached.stderr);
    assert_eq!(server.hits(), 2, "cached-only must not request");

    let cached_value = envelope(&cached);
    assert_eq!(cached_value["accounts"][0]["observed_at"], observed_at);
    assert_eq!(cached_value["accounts"][0]["status"], "ok");
    assert!(
        cached_value["accounts"][0]["age_secs"].is_u64(),
        "age is derived: {}",
        cached_value["accounts"][0]["age_secs"]
    );
    assert_eq!(cached_value["accounts"][0]["stale"], false);
}

#[test]
fn refresh_with_an_account_narrows_the_run_to_that_account() {
    let home = temp_home();
    let first = Server::start(fixture_text("ok-full", "usage.json"));
    let second = Server::start(fixture_text("ok-full", "usage.json"));
    let credential = fixture("ok-full", "auth.json");
    fs::write(
        home.path().join("config.toml"),
        format!(
            concat!(
                "[providers.codex]\n",
                "min_interval_secs = 60\n",
                "ttl_secs = 300\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{credential}\" }}\n",
                "options = {{ base_url = \"{first}\" }}\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-home\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{credential}\" }}\n",
                "options = {{ base_url = \"{second}\" }}\n",
            ),
            credential = credential.display(),
            first = first.base_url(),
            second = second.base_url(),
        ),
    )
    .expect("write config");

    let output = run(home.path(), &["refresh", "codex-home", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(first.hits(), 0, "the unasked account is not refreshed");
    assert_eq!(second.hits(), 2);
    let value = envelope(&output);
    let accounts = value["accounts"].as_array().expect("accounts array");
    assert_eq!(accounts.len(), 1, "one account in the envelope");
    assert_eq!(accounts[0]["account"], "codex-home");
}

#[test]
fn get_refreshes_by_default_and_writes_a_snapshot() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_codex_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );

    let output = run(home.path(), &["get", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(server.hits(), 2);
    assert_eq!(envelope(&output)["accounts"][0]["status"], "ok");
    let reset_cards = &envelope(&output)["accounts"][0]["reset_cards"];
    assert_eq!(reset_cards["count"], 2, "the count comes from usage");
    assert_eq!(
        reset_cards["cards"],
        serde_json::Value::Null,
        "this endpoint answered both calls with the usage body, so detail is unknown"
    );
    assert!(
        home.path()
            .join("cache/snapshots/codex-work.json")
            .is_file()
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].starts_with("GET /api/codex/usage HTTP/1.1"),
        "{}",
        requests[0]
    );
    assert!(
        requests[1].starts_with("GET /api/codex/rate-limit-reset-credits HTTP/1.1"),
        "{}",
        requests[1]
    );
    assert!(
        requests[0]
            .to_ascii_lowercase()
            .contains("authorization: bearer redacted-access-token"),
        "{}",
        requests[0]
    );
}

#[test]
fn cached_only_keeps_the_last_snapshot_when_the_credential_is_unreadable() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_codex_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );
    let refreshed = run(home.path(), &["refresh", "--json"]);
    assert_eq!(refreshed.code, 0, "stderr: {}", refreshed.stderr);
    let observed_at = envelope(&refreshed)["accounts"][0]["observed_at"].clone();

    write_codex_config(
        home.path(),
        &server.base_url(),
        Path::new("/nonexistent/quorgi-test-missing-auth.json"),
    );

    let cached = run(home.path(), &["get", "--cached-only", "--json"]);

    assert_eq!(cached.code, 0, "stderr: {}", cached.stderr);
    assert_eq!(server.hits(), 2, "cached-only must not request");
    let value = envelope(&cached);
    assert_eq!(value["accounts"][0]["status"], "ok");
    assert_eq!(
        value["accounts"][0]["windows"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(value["accounts"][0]["observed_at"], observed_at);
}

#[test]
fn refresh_reports_a_failed_account_with_exit_1() {
    let home = temp_home();
    let server = Server::with_status(500, "{\"error\":{\"message\":\"internal error\"}}");
    write_codex_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );

    let output = run(home.path(), &["refresh", "--json"]);

    assert_eq!(output.code, 1, "stderr: {}", output.stderr);
    assert_eq!(server.hits(), 1);
    let value = envelope(&output);
    assert_eq!(value["accounts"][0]["status"], "unavailable");
    assert!(
        value["accounts"][0]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("HTTP 500")),
        "{}",
        output.stdout
    );
    assert!(
        home.path()
            .join("cache/snapshots/codex-work.json")
            .is_file()
    );
}

#[test]
fn neither_output_contains_the_access_token() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_codex_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );

    let cases: &[&[&str]] = &[
        &["refresh", "--json"],
        &["get", "--json"],
        &["get", "--cached-only", "--json"],
    ];
    for arguments in cases {
        let output = run(home.path(), arguments);
        assert!(
            !output.stdout.contains("redacted-access-token"),
            "stdout leaked a token: {}",
            output.stdout
        );
        assert!(
            !output.stderr.contains("redacted-access-token"),
            "stderr leaked a token: {}",
            output.stderr
        );
    }
}
