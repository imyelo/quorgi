//! Behaviour of `quorgi get` as a process: stdout, stderr and exit code.
//!
//! Every test runs the real binary against a temporary `QUORGI_HOME`, so no test
//! reads a real config, a real cache, or a real credential.

use std::fs;
use std::path::Path;
use std::process::Command;

use jiff::Timestamp;
use tempfile::TempDir;

mod support;

struct Output {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(home: &Path, arguments: &[&str]) -> Output {
    run_with(home, arguments, &[])
}

fn run_with(home: &Path, arguments: &[&str], environment: &[(&str, &Path)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quorgi"));
    command
        .args(arguments)
        .env("QUORGI_HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME");

    for (name, value) in environment {
        command.env(name, value);
    }

    let output = command.output().expect("running the quorgi binary");

    Output {
        code: output.status.code().expect("the binary exits with a code"),
        stdout: String::from_utf8(output.stdout).expect("utf8 on stdout"),
        stderr: String::from_utf8(output.stderr).expect("utf8 on stderr"),
    }
}

/// A run with plain string environment variables, such as `COLUMNS`.
fn run_env(home: &Path, arguments: &[&str], environment: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_quorgi"));
    command
        .args(arguments)
        .env("QUORGI_HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME");

    for (name, value) in environment {
        command.env(name, value);
    }

    let output = command.output().expect("running the quorgi binary");

    Output {
        code: output.status.code().expect("the binary exits with a code"),
        stdout: String::from_utf8(output.stdout).expect("utf8 on stdout"),
        stderr: String::from_utf8(output.stderr).expect("utf8 on stderr"),
    }
}

fn temp_home() -> TempDir {
    TempDir::new().expect("temp dir")
}

fn write_config(home: &Path, body: &str) -> std::path::PathBuf {
    let path = home.join("config.toml");
    fs::write(&path, body).expect("write config");
    path
}

const TWO_ACCOUNTS: &str = r#"
[[accounts]]
id = "codex-work"
provider = "codex"

[[accounts]]
id = "codex-home"
provider = "codex"
"#;

#[test]
fn no_config_at_all_is_an_empty_envelope_and_a_hint() {
    let home = temp_home();

    let output = run(home.path(), &["get", "--json"]);

    assert_eq!(output.code, 0);
    assert_eq!(output.stdout, "{\"schema_version\":1,\"accounts\":[]}\n");
    assert_eq!(
        output.stderr.lines().count(),
        1,
        "one hint line, got: {}",
        output.stderr
    );
    assert!(
        output.stderr.starts_with("hint:"),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn accounts_keep_config_order_and_carry_no_order_field() {
    let home = temp_home();
    write_config(home.path(), TWO_ACCOUNTS);

    let output = run(home.path(), &["get", "--cached-only", "--json"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);

    let value: serde_json::Value = serde_json::from_str(&output.stdout).expect("json on stdout");
    let accounts = value["accounts"].as_array().expect("accounts array");
    let ids: Vec<&str> = accounts
        .iter()
        .map(|account| account["account"].as_str().expect("account id"))
        .collect();

    assert_eq!(ids, ["codex-work", "codex-home"]);
    assert!(accounts[0].get("order").is_none());
}

#[test]
fn an_unrefreshed_account_has_exactly_the_contract_shape() {
    let home = temp_home();
    write_config(
        home.path(),
        "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\n",
    );

    let output = run(home.path(), &["get", "--cached-only", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(
        output.stdout,
        concat!(
            "{\"schema_version\":1,\"accounts\":[{",
            "\"account\":\"codex-work\",",
            "\"provider\":\"codex\",",
            "\"status\":\"unavailable\",",
            "\"plan\":null,",
            "\"windows\":[],",
            "\"balance\":null,",
            "\"reset_cards\":null,",
            "\"observed_at\":null,",
            "\"source_time\":null,",
            "\"age_secs\":null,",
            "\"stale\":false,",
            "\"error\":null",
            "}]}\n",
        )
    );
}

#[test]
fn a_syntax_error_names_the_file_and_the_line() {
    let home = temp_home();
    let path = write_config(
        home.path(),
        "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\nenabled = \n",
    );

    let output = run(home.path(), &["get", "--json"]);

    assert_eq!(output.code, 2);
    assert!(output.stdout.is_empty(), "stdout: {}", output.stdout);
    assert!(
        output.stderr.contains(&path.display().to_string()),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("line: 4"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("field:"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        !output.stderr.contains("codex-work"),
        "the document must not be echoed: {}",
        output.stderr
    );
}

#[test]
fn an_unknown_provider_names_the_field_the_value_and_the_line() {
    let home = temp_home();
    let path = write_config(
        home.path(),
        "[[accounts]]\nid = \"glm-work\"\nprovider = \"zai\"\n",
    );

    let output = run(home.path(), &["get", "--json"]);

    assert_eq!(output.code, 2);
    assert!(output.stdout.is_empty(), "stdout: {}", output.stdout);
    assert!(
        output.stderr.contains(&path.display().to_string()),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("line: 3"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("accounts[0].provider"),
        "stderr: {}",
        output.stderr
    );
    assert!(output.stderr.contains("zai"), "stderr: {}", output.stderr);
}

#[test]
fn a_file_credential_without_a_name_is_rejected() {
    let home = temp_home();
    let path = write_config(
        home.path(),
        concat!(
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
            "credential = { kind = \"file\" }\n",
        ),
    );

    let output = run(home.path(), &["get", "--json"]);

    assert_eq!(output.code, 2);
    assert!(output.stdout.is_empty(), "stdout: {}", output.stdout);
    assert!(
        output.stderr.contains(&path.display().to_string()),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("line: 4"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("accounts[0].credential.name"),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn an_unknown_account_exits_2_and_lists_the_configured_ids() {
    let home = temp_home();
    write_config(home.path(), TWO_ACCOUNTS);

    let output = run(home.path(), &["get", "nosuch", "--json"]);

    assert_eq!(output.code, 2);
    assert!(output.stdout.is_empty(), "stdout: {}", output.stdout);
    assert!(
        output.stderr.contains("nosuch"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("codex-work") && output.stderr.contains("codex-home"),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn an_account_argument_selects_a_single_account() {
    let home = temp_home();
    write_config(home.path(), TWO_ACCOUNTS);

    let output = run(
        home.path(),
        &["get", "codex-home", "--cached-only", "--json"],
    );
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);

    let value: serde_json::Value = serde_json::from_str(&output.stdout).expect("json on stdout");
    let accounts = value["accounts"].as_array().expect("accounts array");

    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0]["account"], "codex-home");
}

#[test]
fn a_disabled_account_is_not_listed_but_can_be_asked_for_by_id() {
    let home = temp_home();
    write_config(
        home.path(),
        concat!(
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
            "enabled = false\n",
        ),
    );

    let listed = run(home.path(), &["get", "--cached-only", "--json"]);
    assert_eq!(listed.code, 0, "stderr: {}", listed.stderr);
    assert_eq!(listed.stdout, "{\"schema_version\":1,\"accounts\":[]}\n");

    let asked = run(
        home.path(),
        &["get", "codex-work", "--cached-only", "--json"],
    );
    assert_eq!(asked.code, 0, "stderr: {}", asked.stderr);
    assert!(
        asked.stdout.contains("\"account\":\"codex-work\""),
        "stdout: {}",
        asked.stdout
    );
}

#[test]
fn cached_only_reports_an_unrefreshed_account_without_numbers() {
    let home = temp_home();
    write_config(
        home.path(),
        "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\n",
    );

    let output = run(home.path(), &["get", "--cached-only", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let value: serde_json::Value = serde_json::from_str(&output.stdout).expect("json on stdout");
    let account = &value["accounts"][0];

    assert_eq!(account["account"], "codex-work");
    assert_eq!(account["status"], "unavailable");
    assert_eq!(account["windows"], serde_json::json!([]));
    assert_eq!(account["observed_at"], serde_json::Value::Null);
    assert_eq!(account["age_secs"], serde_json::Value::Null);
    assert_eq!(account["stale"], serde_json::json!(false));
}

#[test]
fn quorgi_home_relocates_config_cache_and_state() {
    let temp = temp_home();
    let elsewhere = temp_home();
    write_config(temp.path(), TWO_ACCOUNTS);
    fs::write(
        elsewhere.path().join("config.toml"),
        "[[accounts]]\nid = \"xdg-account\"\nprovider = \"codex\"\n",
    )
    .expect("write the decoy config");

    let output = run_with(
        temp.path(),
        &["get", "--cached-only", "--json"],
        &[("XDG_CONFIG_HOME", elsewhere.path())],
    );

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        output.stdout.contains("codex-work"),
        "stdout: {}",
        output.stdout
    );
    assert!(
        !output.stdout.contains("xdg-account"),
        "the XDG config must be ignored: {}",
        output.stdout
    );
    assert!(
        temp.path().join("cache").is_dir(),
        "cache under QUORGI_HOME"
    );
    assert!(
        temp.path().join("state").is_dir(),
        "state under QUORGI_HOME"
    );
    assert!(
        !temp.path().join("secrets.toml").exists(),
        "the secret store must not be created by a read"
    );
}

#[test]
fn a_credential_that_cannot_be_used_is_misconfigured_without_network() {
    let home = temp_home();
    write_config(
        home.path(),
        concat!(
            "[[accounts]]\n",
            "id = \"codex-file\"\n",
            "provider = \"codex\"\n",
            "credential = { kind = \"file\", name = \"/nonexistent/quorgi-test-credential.json\" }\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-env\"\n",
            "provider = \"codex\"\n",
            "credential = { kind = \"env\", name = \"QUORGI_TEST_SECRET_ENV_NAME\" }\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-secret\"\n",
            "provider = \"codex\"\n",
            "credential = { kind = \"secret\", name = \"QUORGI_TEST_SECRET_STORE_KEY\" }\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-none\"\n",
            "provider = \"codex\"\n",
            "credential = { kind = \"none\" }\n",
        ),
    );

    let output = run(home.path(), &["get", "--json"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);

    for name in [
        "QUORGI_TEST_SECRET_ENV_NAME",
        "QUORGI_TEST_SECRET_STORE_KEY",
    ] {
        assert!(
            !output.stdout.contains(name),
            "{name} leaked to stdout: {}",
            output.stdout
        );
        assert!(
            !output.stderr.contains(name),
            "{name} leaked to stderr: {}",
            output.stderr
        );
    }

    let value: serde_json::Value = serde_json::from_str(&output.stdout).expect("json on stdout");
    let accounts = value["accounts"].as_array().expect("accounts array");
    assert_eq!(accounts.len(), 4, "all four credential kinds are listed");
    for account in accounts {
        assert_eq!(account["status"], "misconfigured", "{}", output.stdout);
    }
    assert!(
        output
            .stdout
            .contains("/nonexistent/quorgi-test-credential.json"),
        "a credential path is allowed in the diagnostic: {}",
        output.stdout
    );
}

#[test]
fn a_readable_credential_without_a_token_is_misconfigured() {
    let home = temp_home();
    let credential = home.path().join("credential.json");
    fs::write(&credential, "{}").expect("write a fake credential");
    write_config(
        home.path(),
        &format!(
            "[[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\ncredential = {{ kind = \"file\", name = \"{}\" }}\n",
            credential.display()
        ),
    );

    let output = run(home.path(), &["get", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let value: serde_json::Value = serde_json::from_str(&output.stdout).expect("json on stdout");
    assert_eq!(value["accounts"][0]["status"], "misconfigured");
    assert!(
        value["accounts"][0]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("credential.json")),
        "stdout: {}",
        output.stdout
    );
}

#[test]
fn cached_only_reports_old_data_as_stale_without_requesting() {
    let home = temp_home();
    let server = support::Server::start(support::fixture_text("ok-full", "usage.json"));
    write_config(
        home.path(),
        &format!(
            concat!(
                "[providers.codex]\n",
                "min_interval_secs = 60\n",
                "ttl_secs = 300\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{}\" }}\n",
                "options = {{ base_url = \"{}\" }}\n",
            ),
            support::fixture("ok-full", "auth.json").display(),
            server.base_url()
        ),
    );

    let refreshed = run(home.path(), &["refresh", "--json"]);
    assert_eq!(refreshed.code, 0, "stderr: {}", refreshed.stderr);
    assert_eq!(server.hits(), 2);

    // Age the observation by hand: staleness is a function of the stored time and the
    // configured TTL, not of anything the refresh itself recorded.
    let path = home.path().join("cache/snapshots/codex-work.json");
    let mut stored: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("snapshot on disk"))
            .expect("parseable snapshot");
    let twelve_minutes_ago =
        Timestamp::from_second(Timestamp::now().as_second() - 720).expect("timestamp");
    stored["observed_at"] = serde_json::json!(twelve_minutes_ago.to_string());
    fs::write(&path, serde_json::to_string(&stored).expect("serialise")).expect("rewrite snapshot");

    let cached = run(home.path(), &["get", "--cached-only", "--json"]);

    assert_eq!(cached.code, 0, "stderr: {}", cached.stderr);
    assert_eq!(server.hits(), 2, "cached-only never requests");

    let value: serde_json::Value = serde_json::from_str(&cached.stdout).expect("json on stdout");
    let age = value["accounts"][0]["age_secs"]
        .as_u64()
        .expect("an age for an observed snapshot");
    assert!(
        (718..=725).contains(&age),
        "age should be about 720 seconds, got {age}"
    );
    assert_eq!(value["accounts"][0]["stale"], true);
    assert_eq!(value["accounts"][0]["windows"][0]["used_percent"], 42.0);

    // CLI-04: the human line trails the age and still shows the last numbers.
    let text = run(home.path(), &["get", "--cached-only"]);
    assert_eq!(text.code, 0, "stderr: {}", text.stderr);
    let lines: Vec<&str> = text.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "one line per window: {lines:?}");
    assert!(
        lines[0].starts_with("codex-work  5h  42%  "),
        "the old number is still shown: {:?}",
        lines[0]
    );
    assert!(
        lines[0].ends_with("~12m"),
        "the age trails the line: {:?}",
        lines[0]
    );
    assert!(
        lines[1].ends_with("~12m"),
        "the age trails every window: {:?}",
        lines[1]
    );
    assert_eq!(server.hits(), 2, "the human read is cached too");
}

#[test]
fn an_account_with_no_windows_still_shows_its_status_marker() {
    let home = temp_home();
    write_config(home.path(), TWO_ACCOUNTS);

    let output = run(home.path(), &["get", "--cached-only"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "codex-work  !\ncodex-home  !\n");
    assert!(
        !output.stdout.contains('\u{1b}'),
        "no escape bytes: {}",
        output.stdout
    );
}

/// A token the countdown column can carry: `42s`, `5m12s`, `2h5m`, `3d4h`, `now`.
fn is_countdown(token: &str) -> bool {
    if token == "now" {
        return true;
    }

    let mut rest = token;
    let mut units = 0;
    while !rest.is_empty() && units < 2 {
        let digits = rest.chars().take_while(char::is_ascii_digit).count();
        if digits == 0 {
            return false;
        }
        rest = &rest[digits..];
        let mut chars = rest.chars();
        match chars.next() {
            Some('d' | 'h' | 'm' | 's') => {}
            _ => return false,
        }
        rest = chars.as_str();
        units += 1;
    }

    rest.is_empty()
}

#[test]
fn cli_02_the_human_surface_is_one_line_per_window_and_ignores_the_terminal_width() {
    let home = temp_home();
    let server = support::Server::start(support::fixture_text("ok-full", "usage.json"));
    write_config(
        home.path(),
        &format!(
            concat!(
                "[providers.codex]\n",
                "min_interval_secs = 60\n",
                "ttl_secs = 300\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{}\" }}\n",
                "options = {{ base_url = \"{}\" }}\n",
            ),
            support::fixture("ok-full", "auth.json").display(),
            server.base_url()
        ),
    );

    let refreshed = run(home.path(), &["refresh", "--json"]);
    assert_eq!(refreshed.code, 0, "stderr: {}", refreshed.stderr);

    // Both runs must see the same `now` for a byte-for-byte comparison, so the reset
    // moment is pinned into the past: the countdown is then `now` in both runs.
    let path = home.path().join("cache/snapshots/codex-work.json");
    let mut stored: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("snapshot on disk"))
            .expect("parseable snapshot");
    let past = "2026-11-13T00:00:00Z";
    let fresh = Timestamp::now().to_string();
    stored["observed_at"] = serde_json::json!(fresh);
    for window in stored["windows"].as_array_mut().expect("windows") {
        if window["resets_at"].is_string() {
            window["resets_at"] = serde_json::json!(past);
        }
    }
    fs::write(&path, serde_json::to_string(&stored).expect("serialise")).expect("rewrite snapshot");

    let narrow = run_env(home.path(), &["get", "--cached-only"], &[("COLUMNS", "40")]);
    let wide = run_env(
        home.path(),
        &["get", "--cached-only"],
        &[("COLUMNS", "200")],
    );

    assert_eq!(narrow.code, 0, "stderr: {}", narrow.stderr);
    assert_eq!(wide.code, 0, "stderr: {}", wide.stderr);
    assert_eq!(
        narrow.stdout, wide.stdout,
        "the output must not depend on the terminal width"
    );
    assert_eq!(server.hits(), 2, "cached reads never request");

    let lines: Vec<&str> = narrow.stdout.lines().collect();
    assert_eq!(lines.len(), 2, "one line per window: {:?}", lines);
    assert_eq!(lines[0], "codex-work  5h  42%  now");
    assert_eq!(lines[1], "codex-work  7d  71%  now");

    for line in &lines {
        let columns: Vec<&str> = line.split("  ").collect();
        assert_eq!(columns.len(), 4, "four columns: {line:?}");
        assert_eq!(columns[0], "codex-work");
        assert!(columns[2].ends_with('%'), "used percent: {line:?}");
        assert!(is_countdown(columns[3]), "countdown token: {line:?}");
    }

    for forbidden in ["\u{1b}", "…", "..", "█", "░", "▒", "│", "─"] {
        assert!(
            !narrow.stdout.contains(forbidden),
            "the human surface stays plain: {forbidden:?} in {}",
            narrow.stdout
        );
    }
}
