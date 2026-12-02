//! `quorgi doctor` as a process sees it: files in, one diagnosis out, no requests.
//!
//! Every test runs the real binary against a temporary `QUORGI_HOME` that reproduces
//! one of the mistakes this command exists for. The assertions are the contract: which
//! check id reports the problem, what verdict it carries, and what the exit code is
//! (C35: 0 all green, 1 any problem, 2 a config that cannot be read at all).

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde_json::{Value, json};
use support::{Server, envelope, run, run_env, temp_home};

/// Writes one file under the temporary home and returns its path.
fn write(home: &Path, name: &str, text: &str) -> PathBuf {
    let path = home.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(&path, text).expect("write file");
    path
}

/// Writes the secret store with the mode quorgi itself creates it in, so a test about
/// credentials is not also a test about permissions.
fn write_secrets(home: &Path, text: &str) -> PathBuf {
    let path = write(home, "secrets.toml", text);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).expect("chmod secrets");
    }
    path
}

/// A snapshot file the store accepts. `observed_at` absent means "never observed".
fn snapshot(
    home: &Path,
    account: &str,
    provider: &str,
    status: &str,
    observed_at: Option<Timestamp>,
    error: Option<&str>,
) {
    let value = json!({
        "account": account,
        "provider": provider,
        "status": status,
        "plan": null,
        "windows": [],
        "balances": [],
        "reset_cards": null,
        "observed_at": observed_at.map(|at| at.to_string()),
        "source_time": null,
        "error": error.map(|message| json!({ "message": message })),
    });
    write(
        home,
        &format!("cache/snapshots/{account}.json"),
        &value.to_string(),
    );
}

/// One check's row from `doctor --json`, or a panic naming what was missing.
fn check<'a>(value: &'a Value, id: &str) -> &'a Value {
    value["checks"]
        .as_array()
        .expect("checks array")
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no check \"{id}\" in {}", value["checks"]))
}

fn status<'a>(value: &'a Value, id: &str) -> &'a str {
    check(value, id)["status"].as_str().expect("status")
}

fn detail<'a>(value: &'a Value, id: &str) -> &'a str {
    check(value, id)["detail"].as_str().expect("detail")
}

// DOC-01
#[test]
fn a_healthy_config_is_green_and_says_no_request_was_made() {
    let home = temp_home();
    let server = Server::start("{}");
    let secret = "plain-doctor-token-marker";
    write(
        home.path(),
        "config.toml",
        &format!(
            concat!(
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"secret\", name = \"codex-work\" }}\n",
                "options = {{ base_url = \"{}\" }}\n",
            ),
            server.base_url()
        ),
    );
    write_secrets(home.path(), &format!("codex-work = \"{secret}\"\n"));
    snapshot(
        home.path(),
        "codex-work",
        "codex",
        "ok",
        Some(Timestamp::now()),
        None,
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let value = envelope(&output);
    assert_eq!(value["schema_version"], 1);
    assert_eq!(
        value.as_object().map(|envelope| envelope.len()),
        Some(2),
        "the envelope holds only the version and the checks"
    );
    for row in value["checks"].as_array().expect("checks") {
        let keys: Vec<&String> = row.as_object().expect("row").keys().collect();
        assert_eq!(
            keys,
            ["detail", "id", "status"],
            "a row is exactly three keys"
        );
    }

    let pairs: Vec<String> = value["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .map(|row| {
            format!(
                "{}={}",
                row["id"].as_str().unwrap_or("?"),
                row["status"].as_str().unwrap_or("?")
            )
        })
        .collect();
    let statuses: Vec<&str> = value["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .map(|row| row["status"].as_str().expect("status"))
        .collect();
    assert!(
        statuses
            .iter()
            .all(|status| ["ok", "skip"].contains(status)),
        "a healthy home has nothing to warn about: {pairs:?}"
    );

    assert_eq!(status(&value, "account.credential"), "ok");
    assert_eq!(status(&value, "account.status"), "ok");
    assert_eq!(status(&value, "account.token"), "skip");
    assert!(
        detail(&value, "network.none").contains("no request was made"),
        "{}",
        detail(&value, "network.none")
    );
    assert!(
        detail(&value, "network.none").contains("accounts test"),
        "the report must point at the live check"
    );

    let text = run(home.path(), &["doctor"]);
    assert_eq!(text.code, 0, "stderr: {}", text.stderr);
    assert!(
        text.stdout.contains("all checks passed."),
        "{}",
        text.stdout
    );
    assert!(
        text.stdout.contains("no network requests"),
        "{}",
        text.stdout
    );

    assert_eq!(server.hits(), 0, "doctor must not open a socket");
    for stream in [&output.stdout, &output.stderr, &text.stdout] {
        assert!(!stream.contains(secret), "the credential leaked: {stream}");
    }
}

// DOC-01
#[test]
fn doctor_creates_no_directory() {
    let home = temp_home();

    let output = run(home.path(), &["doctor"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        !home.path().join("cache").exists() && !home.path().join("state").exists(),
        "doctor must not create the layout that other commands create"
    );
}

// DOC-02
#[test]
fn a_base_url_that_names_the_endpoint_is_redundant_not_broken() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"minimax-work\"\n",
            "provider = \"minimax\"\n",
            "credential = { kind = \"secret\", name = \"minimax-work\" }\n",
            "options = { base_url = \"https://api.minimaxi.com/v1/token_plan/remains\" }\n",
        ),
    );
    write_secrets(home.path(), "minimax-work = \"key\"\n");

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0, "the adapter deduplicates the path");
    let value = envelope(&output);
    assert_eq!(status(&value, "account.base_url"), "ok");
    let detail = detail(&value, "account.base_url");
    assert!(detail.contains("/v1/token_plan/remains"), "{detail}");
    assert!(detail.contains("redundant"), "{detail}");
    assert!(detail.contains("deduplicates"), "{detail}");
    assert!(!detail.contains("404"), "{detail}");

    let text = run(home.path(), &["doctor"]);
    assert_eq!(text.code, 0);
    assert!(text.stdout.contains("account.base_url"), "{}", text.stdout);
}

// DOC-02
#[test]
fn a_base_url_path_that_is_not_an_endpoint_is_a_warning() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"minimax-work\"\n",
            "provider = \"minimax\"\n",
            "credential = { kind = \"secret\", name = \"minimax-work\" }\n",
            "options = { base_url = \"https://api.minimaxi.com/minimax\" }\n",
        ),
    );
    write_secrets(home.path(), "minimax-work = \"key\"\n");

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0, "advice is a warning, not a failure");
    let value = envelope(&output);
    assert_eq!(status(&value, "account.base_url"), "warn");
    let detail = detail(&value, "account.base_url");
    assert!(detail.contains("/minimax"), "{detail}");
    assert!(detail.contains("404"), "{detail}");
    assert!(detail.contains("host alone"), "{detail}");
}

// DOC-02
#[test]
fn a_base_url_without_a_path_is_fine() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"minimax-work\"\n",
            "provider = \"minimax\"\n",
            "credential = { kind = \"secret\", name = \"minimax-work\" }\n",
            "options = { base_url = \"https://api.minimaxi.com\" }\n",
        ),
    );
    write_secrets(home.path(), "minimax-work = \"key\"\n");

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0);
    let value = envelope(&output);
    assert_eq!(status(&value, "account.base_url"), "ok");
    assert!(detail(&value, "account.base_url").contains("carries no endpoint path"));
}

// DOC-02
#[test]
fn a_gateway_root_path_is_not_a_warning() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
            "credential = { kind = \"secret\", name = \"codex-work\" }\n",
            "options = { base_url = \"https://chatgpt.com/backend-api\" }\n",
        ),
    );
    write_secrets(home.path(), "codex-work = \"key\"\n");

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0);
    let value = envelope(&output);
    assert_eq!(status(&value, "account.base_url"), "ok");
    assert!(
        detail(&value, "account.base_url").contains("gateway root"),
        "{}",
        detail(&value, "account.base_url")
    );
}

// DOC-03
#[test]
fn an_sk_key_with_a_user_id_is_told_to_use_token_mode() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"relay-account\"\n",
            "provider = \"newapi\"\n",
            "credential = { kind = \"secret\", name = \"relay-account\" }\n",
            "options = { base_url = \"https://relay.example.com\", user_id = 7 }\n",
            "\n",
            "[[accounts]]\n",
            "id = \"relay-token\"\n",
            "provider = \"newapi\"\n",
            "credential = { kind = \"secret\", name = \"relay-token\" }\n",
            "options = { base_url = \"https://relay.example.com\" }\n",
        ),
    );
    write_secrets(
        home.path(),
        "relay-account = \"sk-account-mode-key\"\nrelay-token = \"sk-token-mode-key\"\n",
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0, "advice is a warning, not a failure");
    let value = envelope(&output);
    let rows: Vec<&Value> = value["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .filter(|row| row["id"] == "account.newapi_mode")
        .collect();
    assert_eq!(rows.len(), 2, "one row per newapi account");

    let warned = rows
        .iter()
        .find(|row| row["status"] == "warn")
        .expect("the account-mode key is warned about");
    let detail = warned["detail"].as_str().expect("detail");
    assert!(detail.contains("relay-account"), "{detail}");
    assert!(detail.contains("remove options.user_id"), "{detail}");

    let fine = rows
        .iter()
        .find(|row| row["status"] == "ok")
        .expect("token mode with an sk- key is correct");
    assert!(
        fine["detail"]
            .as_str()
            .expect("detail")
            .contains("token mode")
    );
}

// DOC-04
#[test]
fn an_expired_jwt_is_reported_with_its_expiry_moment() {
    let home = temp_home();
    let expired = synthetic_jwt(Timestamp::now().as_second() - 120);
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
            "credential = { kind = \"secret\", name = \"codex-work\" }\n",
        ),
    );
    write_secrets(home.path(), &format!("codex-work = \"{expired}\"\n"));
    snapshot(
        home.path(),
        "codex-work",
        "codex",
        "unauthenticated",
        None,
        Some("the provider rejected the credential"),
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 1);
    let value = envelope(&output);
    assert_eq!(status(&value, "account.token"), "fail");
    assert!(
        detail(&value, "account.token").contains("expired at"),
        "{}",
        detail(&value, "account.token")
    );
    let reason = detail(&value, "account.unauthenticated_reason");
    assert!(reason.contains("expired"), "{reason}");
    assert!(reason.contains("never refreshes"), "{reason}");
    assert!(!output.stdout.contains(&expired), "the token leaked");
}

// DOC-04b
#[test]
fn an_expired_token_is_a_warning_for_a_provider_that_renews_it_itself() {
    let home = temp_home();
    let expired = synthetic_jwt(Timestamp::now().as_second() - 120);
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"antigravity\"\n",
            "provider = \"antigravity\"\n",
            "credential = { kind = \"secret\", name = \"antigravity\" }\n",
        ),
    );
    write_secrets(home.path(), &format!("antigravity = \"{expired}\"\n"));
    snapshot(home.path(), "antigravity", "antigravity", "ok", None, None);

    let output = run(home.path(), &["doctor", "--json"]);
    let value = envelope(&output);

    assert_eq!(
        status(&value, "account.token"),
        "warn",
        "command mode runs the CLI, which renews this token on the way"
    );
    let detail = detail(&value, "account.token");
    assert!(detail.contains("expired at"), "{detail}");
    assert!(detail.contains("renews it itself"), "{detail}");
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(!output.stdout.contains(&expired), "the token leaked");
}

// DOC-04c
#[test]
fn an_http_mode_account_without_a_credential_is_named_before_any_request() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"antigravity\"\n",
            "provider = \"antigravity\"\n",
            "credential = { kind = \"none\" }\n",
            "options = { mode = \"http\" }\n",
        ),
    );
    snapshot(home.path(), "antigravity", "antigravity", "ok", None, None);

    let output = run(home.path(), &["doctor", "--json"]);
    let value = envelope(&output);

    assert_eq!(status(&value, "account.antigravity_mode"), "fail");
    let detail = detail(&value, "account.antigravity_mode");
    assert!(detail.contains("keychain"), "{detail}");
    assert!(detail.contains("gemini/antigravity"), "{detail}");
    assert_eq!(output.code, 1);
}

// DOC-04d
#[test]
fn a_command_mode_account_is_not_asked_for_a_credential() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"antigravity\"\n",
            "provider = \"antigravity\"\n",
            "credential = { kind = \"none\" }\n",
            "options = { mode = \"command\" }\n",
        ),
    );
    snapshot(home.path(), "antigravity", "antigravity", "ok", None, None);

    let output = run(home.path(), &["doctor", "--json"]);
    let value = envelope(&output);

    assert_eq!(status(&value, "account.antigravity_mode"), "ok");
    assert!(
        detail(&value, "account.antigravity_mode").contains("owns the login"),
        "{}",
        detail(&value, "account.antigravity_mode")
    );
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
}

// DOC-05
#[test]
fn the_three_ways_to_be_unauthenticated_read_differently() {
    let unreadable = diagnosis_of_reason("missing-key", "codex");
    let expired_token = synthetic_jwt(Timestamp::now().as_second() - 60);
    let expired = diagnosis_of_reason(&expired_token, "codex");
    let rejected = diagnosis_of_reason("plain-readable-token", "codex");

    assert!(
        unreadable.contains("cannot read the credential"),
        "a missing secret must name the source: {unreadable}"
    );
    assert!(
        expired.contains("expired") && expired.contains("never refreshes"),
        "an expired token must say so: {expired}"
    );
    assert!(
        rejected.contains("the provider rejected it"),
        "a readable token must blame the provider: {rejected}"
    );
    assert_ne!(unreadable, expired);
    assert_ne!(expired, rejected);
    assert_ne!(unreadable, rejected);
}

/// One home whose stored status is `unauthenticated`, with the credential named by
/// `credential` (a secret value, or `missing-key` for an absent secret).
fn diagnosis_of_reason(credential: &str, provider: &str) -> String {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        &format!(
            concat!(
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"{}\"\n",
                "credential = {{ kind = \"secret\", name = \"codex-work\" }}\n",
            ),
            provider
        ),
    );
    if credential != "missing-key" {
        write_secrets(home.path(), &format!("codex-work = \"{credential}\"\n"));
    }
    snapshot(
        home.path(),
        "codex-work",
        provider,
        "unauthenticated",
        None,
        Some("HTTP 401: Invalid API key"),
    );

    let output = run(home.path(), &["doctor", "--json"]);
    assert_eq!(output.code, 1, "stderr: {}", output.stderr);
    let value = envelope(&output);
    detail(&value, "account.unauthenticated_reason").to_string()
}

// DOC-06
#[cfg(unix)]
#[test]
fn a_world_readable_secret_store_is_warned_about_without_failing() {
    use std::os::unix::fs::PermissionsExt;

    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
            "credential = { kind = \"secret\", name = \"codex-work\" }\n",
        ),
    );
    let secrets = write(home.path(), "secrets.toml", "codex-work = \"key\"\n");
    fs::set_permissions(&secrets, fs::Permissions::from_mode(0o644)).expect("chmod");
    snapshot(
        home.path(),
        "codex-work",
        "codex",
        "ok",
        Some(Timestamp::now()),
        None,
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0, "a permission warning is not a problem");
    let value = envelope(&output);
    assert_eq!(status(&value, "file.secrets"), "warn");
    let detail = detail(&value, "file.secrets");
    assert!(detail.contains("0644"), "{detail}");
    assert!(detail.contains("0600"), "{detail}");

    let strict = fs::Permissions::from_mode(0o600);
    fs::set_permissions(&secrets, strict).expect("chmod");
    let output = run(home.path(), &["doctor", "--json"]);
    assert_eq!(status(&envelope(&output), "file.secrets"), "ok");
}

// DOC-07
#[test]
fn an_unknown_field_is_named_by_its_path_and_line() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"zai-work\"\n",
            "provider = \"zai\"\n",
            "enabeld = false\n",
            "options = { base_uri = \"https://api.z.ai\" }\n",
        ),
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 1);
    let value = envelope(&output);
    assert_eq!(status(&value, "config.fields"), "fail");
    let detail = detail(&value, "config.fields");
    assert!(detail.contains("accounts[0].enabeld"), "{detail}");
    assert!(detail.contains("accounts[0].options.base_uri"), "{detail}");
    assert!(detail.contains("line 4"), "{detail}");
}

// DOC-08
#[test]
fn a_config_that_cannot_be_read_or_parsed_exits_two() {
    let syntax = temp_home();
    write(syntax.path(), "config.toml", "[[accounts]\nid = \"x\"\n");
    let output = run(syntax.path(), &["doctor", "--json"]);
    assert_eq!(
        output.code, 2,
        "a syntax error is not a finding, it is no input"
    );
    let value = envelope(&output);
    assert_eq!(status(&value, "config.valid"), "fail");
    assert!(
        detail(&value, "config.valid").contains("not TOML"),
        "{}",
        detail(&value, "config.valid")
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;

        let unreadable = temp_home();
        let config = write(
            unreadable.path(),
            "config.toml",
            "[[accounts]]\nid = \"x\"\nprovider = \"codex\"\n",
        );
        fs::set_permissions(&config, fs::Permissions::from_mode(0o000)).expect("chmod");

        let output = run(unreadable.path(), &["doctor", "--json"]);
        assert_eq!(output.code, 2);
        assert_eq!(status(&envelope(&output), "file.config"), "fail");
        fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).expect("chmod back");
    }
}

// DOC-09
#[test]
fn an_unknown_provider_is_a_finding_not_a_parse_failure() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        "[[accounts]]\nid = \"glm-work\"\nprovider = \"zaii\"\n",
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(
        output.code, 1,
        "the field is nameable, so this is a finding"
    );
    let value = envelope(&output);
    assert_eq!(status(&value, "config.valid"), "fail");
    let detail = detail(&value, "config.valid");
    assert!(detail.contains("accounts[0].provider"), "{detail}");
    assert!(detail.contains("zaii"), "{detail}");
}

// DOC-10
#[test]
fn a_non_sk_credential_in_token_mode_is_told_to_use_account_mode() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"relay-token\"\n",
            "provider = \"newapi\"\n",
            "credential = { kind = \"secret\", name = \"relay-token\" }\n",
            "options = { base_url = \"https://relay.example.com\" }\n",
            "\n",
            "[[accounts]]\n",
            "id = \"relay-account\"\n",
            "provider = \"newapi\"\n",
            "credential = { kind = \"secret\", name = \"relay-account\" }\n",
            "options = { base_url = \"https://relay.example.com\", mode = \"account\" }\n",
        ),
    );
    write_secrets(
        home.path(),
        "relay-token = \"account-access-token\"\nrelay-account = \"account-access-token\"\n",
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(
        output.code, 0,
        "advice is a warning, not a failure: {}",
        output.stderr
    );
    let value = envelope(&output);
    let rows: Vec<&Value> = value["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .filter(|row| row["id"] == "account.newapi_mode")
        .collect();
    assert_eq!(rows.len(), 2, "one row per newapi account");

    let warned = rows
        .iter()
        .find(|row| row["status"] == "warn")
        .expect("an access token in token mode is warned about");
    let detail = warned["detail"].as_str().expect("detail");
    assert!(detail.contains("relay-token"), "{detail}");
    assert!(detail.contains("/api/usage/token/"), "{detail}");
    assert!(
        detail.contains("options.mode = \"account\""),
        "the setting that fixes it is named: {detail}"
    );

    let fine = rows
        .iter()
        .find(|row| row["status"] == "ok")
        .expect("mode = account with an access token is correct");
    let detail = fine["detail"].as_str().expect("detail");
    assert!(detail.contains("relay-account"), "{detail}");
    assert!(detail.contains("account mode"), "{detail}");
}

// DOC-11
#[test]
fn an_unknown_newapi_mode_is_reported_rather_than_guessed() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"relay-account\"\n",
            "provider = \"newapi\"\n",
            "credential = { kind = \"secret\", name = \"relay-account\" }\n",
            "options = { base_url = \"https://relay.example.com\", mode = \"jwt\" }\n",
        ),
    );
    write_secrets(home.path(), "relay-account = \"sk-account-key\"\n");

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 1, "a value the adapter refuses is a finding");
    let value = envelope(&output);
    assert_eq!(status(&value, "account.newapi_mode"), "fail");
    let detail = detail(&value, "account.newapi_mode");
    assert!(
        detail.contains("jwt"),
        "the value written is named: {detail}"
    );
    assert!(detail.contains("account"), "{detail}");
    assert!(detail.contains("token"), "{detail}");
}

fn synthetic_jwt(exp: i64) -> String {
    format!(
        "eyJhbGciOiJub25lIn0.{}.c2lnbmF0dXJl",
        base64url_encode(format!("{{\"exp\":{exp}}}").as_bytes())
    )
}

// --- Pane keybinding ----------------------------------------------------------

/// Runs `doctor --json` against a Herdr config the test wrote, and returns the report
/// with its exit code, because both are part of the contract.
fn pane_keybinding(home: &Path, quorgi_key: Option<&str>, herdr: &str) -> (support::Output, Value) {
    let mut config = String::new();
    if let Some(key) = quorgi_key {
        config.push_str(&format!("[pane]\nkey = \"{key}\"\n"));
    }
    write(home, "config.toml", &config);

    let herdr_path = write(home, "herdr/config.toml", herdr);
    let output = run_env(
        home,
        &["doctor", "--json"],
        &[("HERDR_CONFIG_PATH", herdr_path.to_str().expect("utf8"))],
    );
    let value = envelope(&output);
    (output, value)
}

// DOC-01
#[test]
fn two_bindings_on_one_key_are_a_failure() {
    let home = temp_home();
    let herdr = concat!(
        "[[keys.command]]\n",
        "key = \"prefix+u\"\n",
        "command = \"workspace list\"\n",
        "\n",
        "[[keys.command]]\n",
        "key = \"prefix+u\"\n",
        "type = \"plugin_action\"\n",
        "command = \"quorgi.open\"\n",
    );

    let (output, value) = pane_keybinding(home.path(), Some("prefix+u"), herdr);

    assert_eq!(output.code, 1, "stderr: {}", output.stderr);
    assert_eq!(status(&value, "pane.keybinding"), "fail");
    let detail = detail(&value, "pane.keybinding");
    assert!(detail.contains("workspace list"), "{detail}");
    assert!(detail.contains("Herdr runs one"), "{detail}");
}

// DOC-01
#[test]
fn a_herdr_default_key_is_a_warning_because_the_builtin_wins() {
    let home = temp_home();
    let herdr = concat!(
        "[[keys.command]]\n",
        "key = \"prefix+g\"\n",
        "type = \"plugin_action\"\n",
        "command = \"quorgi.open\"\n",
    );

    let (output, value) = pane_keybinding(home.path(), Some("prefix+g"), herdr);

    assert_eq!(
        output.code, 0,
        "a builtin clash is worth fixing but not broken: {}",
        output.stderr
    );
    assert_eq!(status(&value, "pane.keybinding"), "warn");
    let detail = detail(&value, "pane.keybinding");
    assert!(detail.contains("built-in default"), "{detail}");
    assert!(detail.contains("never fires"), "{detail}");
    assert!(detail.contains("prefix+u"), "{detail}");
}

// DOC-01
#[test]
fn a_free_key_with_no_competing_binding_is_ok() {
    let home = temp_home();
    let herdr = concat!(
        "[[keys.command]]\n",
        "key = \"prefix+s\"\n",
        "command = \"workspace list\"\n",
        "\n",
        "[[keys.command]]\n",
        "key = \"prefix+u\"\n",
        "type = \"plugin_action\"\n",
        "command = \"quorgi.open\"\n",
    );

    let (output, value) = pane_keybinding(home.path(), Some("prefix+u"), herdr);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(status(&value, "pane.keybinding"), "ok");
    assert!(detail(&value, "pane.keybinding").contains("free"));
}

// DOC-01
#[test]
fn a_binding_can_be_judged_even_when_quorgi_config_names_no_key() {
    let home = temp_home();
    let herdr = concat!(
        "[[keys.command]]\n",
        "key = \"prefix+u\"\n",
        "type = \"plugin_action\"\n",
        "command = \"quorgi.open\"\n",
    );

    let (output, value) = pane_keybinding(home.path(), None, herdr);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    // The binding in Herdr's file is what fires, so it is judged even when quorgi's
    // own config never named a key.
    assert_eq!(status(&value, "pane.keybinding"), "ok");
    assert!(detail(&value, "pane.keybinding").contains("free"));
}

// DOC-12
#[test]
fn an_uncapped_newapi_key_says_where_the_balance_actually_lives() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[[accounts]]\n",
            "id = \"relay-token\"\n",
            "provider = \"newapi\"\n",
            "credential = { kind = \"secret\", name = \"relay-token\" }\n",
            "options = { base_url = \"https://relay.example.com\" }\n",
            "\n",
            "[[accounts]]\n",
            "id = \"relay-account\"\n",
            "provider = \"newapi\"\n",
            "credential = { kind = \"secret\", name = \"relay-account\" }\n",
            "options = { base_url = \"https://relay.example.com\", mode = \"account\" }\n",
        ),
    );
    write_secrets(
        home.path(),
        "relay-token = \"sk-synthetic-key\"\nrelay-account = \"account-access-token\"\n",
    );
    // Both accounts are uncapped. Only the token-mode one has asked the question the
    // balance answers, because an account-mode site says so about the account itself.
    for account in ["relay-token", "relay-account"] {
        write(
            home.path(),
            &format!("cache/snapshots/{account}.json"),
            &json!({
                "account": account,
                "provider": "newapi",
                "status": "ok",
                "plan": null,
                "unlimited": true,
                "windows": [],
                "balances": [],
                "reset_cards": null,
                "observed_at": Timestamp::now().to_string(),
                "source_time": null,
                "error": null,
            })
            .to_string(),
        );
    }

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let value = envelope(&output);
    let rows: Vec<&Value> = value["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .filter(|row| row["id"] == "account.newapi_balance")
        .collect();

    // One row, for the token-mode account: an sk- key is the only credential that
    // cannot reach the balance, so that is the only account the advice fits.
    assert_eq!(rows.len(), 1, "one row, for the key-mode account");
    assert_eq!(rows[0]["status"], "warn");
    let text = rows[0]["detail"].as_str().expect("detail");
    assert!(text.contains("system access token"), "{text}");
    assert!(text.contains("options.mode = \"account\""), "{text}");
}

// DOC-13
#[test]
fn doctor_holds_a_precondition_the_memo_disagrees_with() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[precondition.public_ip]\n",
            "expect = [\"203.0.113.7\", \"2001:db8::1\"]\n",
            "endpoint = \"http://127.0.0.1:9/ip\"\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
        ),
    );
    write(
        home.path(),
        "state/state.json",
        &json!({
            "accounts": {},
            "public_ip": { "address": "198.51.100.4", "at": Timestamp::now().to_string() },
        })
        .to_string(),
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(
        output.code, 0,
        "a warning is not a failure: {}",
        output.stderr
    );
    let value = envelope(&output);
    assert_eq!(status(&value, "precondition.public_ip"), "warn");
    let text = detail(&value, "precondition.public_ip");
    assert!(text.contains("203.0.113.7"), "{text}");
    assert!(
        text.contains("2001:db8::1"),
        "the whole list is reported: {text}"
    );
    assert!(text.contains("endpoint http://127.0.0.1:9/ip"), "{text}");
    assert!(text.contains("the last answer was 198.51.100.4"), "{text}");
    assert!(text.contains("public IP mismatch"), "{text}");
}

// DOC-13
#[test]
fn doctor_passes_a_precondition_the_memo_satisfies() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[precondition.public_ip]\n",
            "expect = \"203.0.113.7\"\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
        ),
    );
    write(
        home.path(),
        "state/state.json",
        &json!({
            "accounts": {},
            "public_ip": { "address": "203.0.113.7", "at": Timestamp::now().to_string() },
        })
        .to_string(),
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let value = envelope(&output);
    assert_eq!(status(&value, "precondition.public_ip"), "ok");
    let text = detail(&value, "precondition.public_ip");
    assert!(text.contains("203.0.113.7"), "{text}");
    assert!(text.contains("every refresh may run"), "{text}");
}

// DOC-13
#[test]
fn doctor_says_a_precondition_has_no_answer_yet() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        concat!(
            "[precondition.public_ip]\n",
            "expect = \"203.0.113.7\"\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
        ),
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let value = envelope(&output);
    assert_eq!(
        status(&value, "precondition.public_ip"),
        "skip",
        "doctor never asks an echo endpoint, so an unresolved address is not a fault"
    );
    let text = detail(&value, "precondition.public_ip");
    assert!(text.contains("no public address is known yet"), "{text}");
    assert!(text.contains("doctor makes no requests"), "{text}");
}

// DOC-13
#[test]
fn a_held_account_is_not_a_problem_to_fix() {
    let home = temp_home();
    write(
        home.path(),
        "config.toml",
        "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\n",
    );
    snapshot(
        home.path(),
        "codex-work",
        "codex",
        "held",
        Some(Timestamp::now()),
        Some("public IP mismatch: got 198.51.100.4, want 203.0.113.7"),
    );

    let output = run(home.path(), &["doctor", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let value = envelope(&output);
    assert_eq!(
        status(&value, "account.status"),
        "ok",
        "a precondition doing its job is configured behaviour, not a fault"
    );
    let text = detail(&value, "account.status");
    assert!(text.contains("held:"), "the status and its reason: {text}");
    assert!(text.contains("public IP mismatch"), "{text}");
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
