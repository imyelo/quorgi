//! `quorgi accounts` as a process sees it: configuration in, candidates out.
//!
//! Each case runs the real binary against a temporary `QUORGI_HOME`. Discovery tests
//! also relocate `HOME` and `CODEX_HOME`, and point `QUORGI_MAGPIE_URL` at a loopback
//! stub or a closed port, so no test reads a real Codex home or a real magpie service.
//!
//! The assertions are the contract: declaration order, the source of a credential
//! (never its value), C22's exit codes, byte preservation around an insertion, and
//! that discovery creates nothing on disk.

mod support;

use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use serde_json::Value;
use support::{Server, envelope, run, run_env, temp_home};

fn write(home: &Path, name: &str, text: &str) -> PathBuf {
    let path = home.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(&path, text).expect("write file");
    path
}

fn write_config(home: &Path, text: &str) {
    write(home, "config.toml", text);
}

fn source<'a>(value: &'a Value, provider: &str) -> &'a Value {
    value["sources"]
        .as_array()
        .expect("sources array")
        .iter()
        .find(|source| source["provider"] == provider)
        .unwrap_or_else(|| panic!("no source for {provider} in {}", value["sources"]))
}

fn candidate_sources(source: &Value) -> Vec<&str> {
    source["candidates"]
        .as_array()
        .expect("candidates array")
        .iter()
        .map(|candidate| candidate["source"].as_str().expect("source"))
        .collect()
}

/// A discover run with isolated Codex locations and an explicit magpie address.
fn discover(home: &Path, magpie_url: &str) -> support::Output {
    let user_home = home.join("user-home");
    let codex_home = home.join("codex-home");
    fs::create_dir_all(&user_home).expect("user home");
    fs::create_dir_all(&codex_home).expect("codex home");

    let user_home = user_home.display().to_string();
    let codex_home = codex_home.display().to_string();

    run_env(
        home,
        &["accounts", "discover", "--json"],
        &[
            ("HOME", &user_home),
            ("CODEX_HOME", &codex_home),
            ("QUORGI_MAGPIE_URL", magpie_url),
        ],
    )
}

const TWO_ACCOUNTS: &str = concat!(
    "[[accounts]]\n",
    "id = \"codex-work\"\n",
    "provider = \"codex\"\n",
    "label = \"Work\"\n",
    "credential = { kind = \"secret\", name = \"codex-work\" }\n",
    "options = { base_url = \"https://relay.example.com\" }\n",
    "\n",
    "[[accounts]]\n",
    "id = \"magpie-zai\"\n",
    "provider = \"magpie\"\n",
    "credential = { kind = \"none\" }\n",
    "options = { upstream = \"zai/plan\" }\n",
);

// ACC-01
#[test]
fn list_reports_every_field_in_configuration_order() {
    let home = temp_home();
    write_config(home.path(), TWO_ACCOUNTS);

    let output = run(home.path(), &["accounts", "list", "--json"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let value = envelope(&output);
    assert_eq!(value["schema_version"], 1);
    let accounts = value["accounts"].as_array().expect("accounts");
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[0]["id"], "codex-work");
    assert_eq!(accounts[0]["label"], "Work");
    assert_eq!(accounts[0]["provider"], "codex");
    assert_eq!(accounts[0]["enabled"], true);
    assert_eq!(accounts[0]["credential"]["kind"], "secret");
    assert_eq!(accounts[0]["credential"]["source"], "codex-work");
    assert_eq!(accounts[0]["options"][0], "base_url");
    assert_eq!(accounts[1]["id"], "magpie-zai");
    assert_eq!(accounts[1]["credential"]["kind"], "none");
    assert_eq!(accounts[1]["options"][0], "upstream");
}

// ACC-02
#[test]
fn list_names_the_source_and_never_the_secret_value() {
    let home = temp_home();
    write_config(home.path(), TWO_ACCOUNTS);
    write(
        home.path(),
        "secrets.toml",
        "codex-work = \"value-that-must-not-appear\"\n",
    );

    let text = run(home.path(), &["accounts", "list"]);
    let json = run(home.path(), &["accounts", "list", "--json"]);

    assert_eq!(text.code, 0, "stderr: {}", text.stderr);
    for output in [&text, &json] {
        assert!(
            !output.stdout.contains("value-that-must-not-appear"),
            "a credential value reached the output: {}",
            output.stdout
        );
    }
    assert!(text.stdout.contains("secret codex-work"), "{}", text.stdout);
    assert!(text.stdout.contains("none"), "{}", text.stdout);
    assert!(
        text.stdout.find("codex-work").expect("first id")
            < text.stdout.find("magpie-zai").expect("second id"),
        "declaration order is the output order: {}",
        text.stdout
    );
}

// ACC-03
#[test]
fn add_then_list_round_trips_and_never_writes_a_secret() {
    let home = temp_home();

    let added = run(
        home.path(),
        &[
            "accounts",
            "add",
            "--id",
            "codex-home",
            "--provider",
            "codex",
            "--label",
            "Home",
            "--credential-kind",
            "secret",
            "--credential-name",
            "codex-home",
            "--option",
            "base_url=https://relay.example.com",
        ],
    );

    assert_eq!(added.code, 0, "stderr: {}", added.stderr);
    assert!(
        !home.path().join("secrets.toml").exists(),
        "add must not create the secret store"
    );
    assert!(
        added.stdout.contains("never writes that file"),
        "the output says the secret is the user's: {}",
        added.stdout
    );

    let listed = run(home.path(), &["accounts", "list", "--json"]);
    assert_eq!(listed.code, 0, "stderr: {}", listed.stderr);
    let value = envelope(&listed);
    let account = &value["accounts"][0];
    assert_eq!(account["id"], "codex-home");
    assert_eq!(account["label"], "Home");
    assert_eq!(account["provider"], "codex");
    assert_eq!(account["enabled"], true);
    assert_eq!(account["credential"]["kind"], "secret");
    assert_eq!(account["credential"]["source"], "codex-home");
    assert_eq!(account["options"][0], "base_url");

    // The same parser `doctor` uses accepts everything `add` wrote.
    let config = quorgi_core::config::load(
        &home.path().join("config.toml"),
        quorgi_providers::PROVIDER_IDS,
    )
    .expect("loadable config")
    .expect("config exists");
    assert_eq!(config.accounts.len(), 1);
    assert_eq!(
        config.accounts[0].option_text("base_url").as_deref(),
        Some("https://relay.example.com")
    );
}

// ACC-04
#[test]
fn add_preserves_comments_blank_lines_and_the_users_key_order() {
    let home = temp_home();
    let before = concat!(
        "# written and ordered by hand\n",
        "\n",
        "[tabbar]\n",
        "trigger_refresh = false\n",
        "\n",
        "[[accounts]]\n",
        "provider = \"codex\" # provider first, deliberately\n",
        "id = \"codex-work\"\n",
        "credential = { kind = \"file\", name = \"/tmp/auth.json\" }\n",
    );
    write_config(home.path(), before);

    let added = run(
        home.path(),
        &[
            "accounts",
            "add",
            "--id",
            "codex-new",
            "--provider",
            "codex",
            "--credential-kind",
            "none",
        ],
    );

    assert_eq!(added.code, 0, "stderr: {}", added.stderr);
    let after = fs::read_to_string(home.path().join("config.toml")).expect("config");
    assert!(
        after.starts_with(before),
        "every byte outside the insertion must survive:\n{after}"
    );
    assert!(after.contains("# written and ordered by hand"), "{after}");
    assert!(
        after
            .find("provider = \"codex\" # provider first")
            .expect("old provider")
            < after.find("id = \"codex-new\"").expect("new id"),
        "the user's field order inside the old account is untouched:\n{after}"
    );

    let config = quorgi_core::config::load(
        &home.path().join("config.toml"),
        quorgi_providers::PROVIDER_IDS,
    )
    .expect("loadable config")
    .expect("config exists");
    let ids: Vec<&str> = config
        .accounts
        .iter()
        .map(|account| account.id.as_str())
        .collect();
    assert_eq!(ids, ["codex-work", "codex-new"]);
    assert_eq!(config.accounts[0].provider.as_str(), "codex");
}

// ACC-05
#[test]
fn a_duplicate_id_is_refused_and_the_file_is_untouched() {
    let home = temp_home();
    write_config(home.path(), TWO_ACCOUNTS);
    let before = fs::read_to_string(home.path().join("config.toml")).expect("config");

    let output = run(
        home.path(),
        &[
            "accounts",
            "add",
            "--id",
            "codex-work",
            "--provider",
            "codex",
        ],
    );

    assert_eq!(output.code, 2, "a rejected add is a config error");
    assert!(output.stderr.contains("--id"), "{}", output.stderr);
    assert!(output.stderr.contains("codex-work"), "{}", output.stderr);
    let after = fs::read_to_string(home.path().join("config.toml")).expect("config");
    assert_eq!(after, before, "a refused add must not rewrite the config");
}

// ACC-06
#[test]
fn an_unregistered_provider_is_refused_and_nothing_is_created() {
    let home = temp_home();

    let output = run(
        home.path(),
        &["accounts", "add", "--id", "glm", "--provider", "zaii"],
    );

    assert_eq!(output.code, 2);
    assert!(output.stderr.contains("--provider"), "{}", output.stderr);
    assert!(output.stderr.contains("zaii"), "{}", output.stderr);
    assert!(
        !home.path().join("config.toml").exists(),
        "a refused add must not create a config"
    );
}

// ACC-07
#[test]
fn a_credential_must_match_the_shape_its_kind_needs() {
    let home = temp_home();

    let missing = run(
        home.path(),
        &[
            "accounts",
            "add",
            "--id",
            "codex-work",
            "--provider",
            "codex",
            "--credential-kind",
            "env",
        ],
    );
    assert_eq!(missing.code, 2);
    assert!(
        missing.stderr.contains("--credential-name"),
        "{}",
        missing.stderr
    );

    let extra = run(
        home.path(),
        &[
            "accounts",
            "add",
            "--id",
            "magpie-zai",
            "--provider",
            "magpie",
            "--credential-kind",
            "none",
            "--credential-name",
            "unwanted",
        ],
    );
    assert_eq!(extra.code, 2);
    assert!(
        extra.stderr.contains("--credential-name"),
        "{}",
        extra.stderr
    );
    assert!(!home.path().join("config.toml").exists());
}

// ACC-08
#[test]
fn an_option_the_provider_does_not_read_is_refused() {
    let home = temp_home();

    let output = run(
        home.path(),
        &[
            "accounts",
            "add",
            "--id",
            "codex-work",
            "--provider",
            "codex",
            "--option",
            "region=eu",
        ],
    );

    assert_eq!(output.code, 2);
    assert!(output.stderr.contains("--option"), "{}", output.stderr);
    assert!(output.stderr.contains("region"), "{}", output.stderr);
    assert!(output.stderr.contains("base_url"), "{}", output.stderr);
    assert!(!home.path().join("config.toml").exists());
}

// ACC-09
#[test]
fn discover_finds_a_codex_auth_file_and_marks_it_configured_after_add() {
    let home = temp_home();
    let codex_home = home.path().join(".codex");
    fs::create_dir_all(&codex_home).expect("codex home");
    let auth = write(
        home.path(),
        ".codex/auth.json",
        "{\"tokens\":{\"access_token\":\"redacted\"}}",
    );
    let canonical = fs::canonicalize(&auth).expect("canonical auth path");
    let canonical_text = canonical.display().to_string();

    // `HOME` holds the default `.codex`; `CODEX_HOME` names the same directory, so the
    // two enumeration paths must deduplicate to one candidate.
    let found = run_env(
        home.path(),
        &["accounts", "discover", "--json"],
        &[
            ("HOME", &home.path().display().to_string()),
            ("CODEX_HOME", &codex_home.display().to_string()),
            ("QUORGI_MAGPIE_URL", "http://127.0.0.1:9"),
        ],
    );
    assert_eq!(found.code, 0, "stderr: {}", found.stderr);
    let value = envelope(&found);
    let codex = source(&value, "codex");
    assert_eq!(codex["status"], "supported");
    assert_eq!(candidate_sources(codex), [canonical_text.as_str()]);
    let candidate = &codex["candidates"][0];
    assert_eq!(candidate["credential"]["kind"], "file");
    assert_eq!(candidate["credential"]["source"], canonical_text);
    assert_eq!(candidate["covered_by"], Value::Null);

    let added = run(
        home.path(),
        &[
            "accounts",
            "add",
            "--id",
            "codex",
            "--provider",
            "codex",
            "--credential-kind",
            "file",
            "--credential-name",
            &canonical_text,
        ],
    );
    assert_eq!(added.code, 0, "stderr: {}", added.stderr);

    let again = run_env(
        home.path(),
        &["accounts", "discover", "--json"],
        &[
            ("HOME", &home.path().display().to_string()),
            ("CODEX_HOME", &codex_home.display().to_string()),
            ("QUORGI_MAGPIE_URL", "http://127.0.0.1:9"),
        ],
    );
    assert_eq!(again.code, 0, "stderr: {}", again.stderr);
    let value = envelope(&again);
    assert_eq!(
        source(&value, "codex")["candidates"][0]["covered_by"],
        "codex"
    );
}

// ACC-10
#[test]
fn discover_without_a_codex_auth_file_lists_no_candidates() {
    let home = temp_home();

    let output = discover(home.path(), "http://127.0.0.1:9");

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let value = envelope(&output);
    let codex = source(&value, "codex");
    assert_eq!(codex["status"], "supported");
    assert_eq!(codex["candidates"], serde_json::json!([]));
}

// ACC-11
#[test]
fn discover_lists_magpie_upstreams_against_a_loopback_stub() {
    let home = temp_home();
    let server = Server::start(
        r#"{"data":[
            {"provider":"zai","name":"Z.ai","kind":"plan"},
            {"provider":"minimax-cn","kind":"plan"},
            {"provider":"zai","kind":"plan"}
        ]}"#,
    );
    write_config(
        home.path(),
        &format!(
            concat!(
                "[[accounts]]\n",
                "id = \"magpie-zai\"\n",
                "provider = \"magpie\"\n",
                "credential = {{ kind = \"none\" }}\n",
                "options = {{ upstream = \"zai/plan\", base_url = \"{}\" }}\n",
            ),
            server.base_url(),
        ),
    );

    let output = discover(home.path(), &server.base_url());

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(server.hits(), 1, "discovery asks the local service once");
    let value = envelope(&output);
    let magpie = source(&value, "magpie");
    assert_eq!(magpie["status"], "supported");
    assert_eq!(candidate_sources(magpie), ["zai/plan", "minimax-cn/plan"]);

    let listed: Vec<&Value> = magpie["candidates"]
        .as_array()
        .expect("candidates")
        .iter()
        .collect();
    assert_eq!(listed[0]["credential"]["kind"], "none");
    assert_eq!(listed[0]["options"][0]["key"], "upstream");
    assert_eq!(listed[0]["options"][0]["value"], "zai/plan");
    assert_eq!(listed[0]["options"][1]["key"], "base_url");
    assert_eq!(listed[0]["options"][1]["value"], server.base_url());
    assert_eq!(listed[0]["covered_by"], "magpie-zai");
    assert_eq!(listed[1]["covered_by"], Value::Null);
    assert_eq!(listed[0]["suggested_id"], "magpie-zai-plan");
}

#[test]
fn discovery_distinguishes_the_same_magpie_upstream_on_different_services() {
    let home = temp_home();
    let server = Server::start(r#"{"data":[{"provider":"zai","kind":"plan"}]}"#);
    write_config(
        home.path(),
        "[[accounts]]\nid='default-service'\nprovider='magpie'\ncredential={kind='none'}\noptions={upstream='zai/plan'}\n",
    );
    let output = discover(home.path(), &server.base_url());
    assert_eq!(output.code, 0, "{}", output.stderr);
    let value = envelope(&output);
    let candidate = &source(&value, "magpie")["candidates"][0];
    assert_eq!(candidate["covered_by"], Value::Null);
    assert_eq!(candidate["options"][1]["value"], server.base_url());
}

// ACC-12
#[test]
fn an_unreachable_magpie_is_a_note_and_every_other_provider_still_answers() {
    let home = temp_home();
    // A port that was just released, so the connection is refused rather than routed.
    let port = TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("address")
        .port();
    let unreachable = format!("http://127.0.0.1:{port}");

    let output = discover(home.path(), &unreachable);

    assert_eq!(
        output.code, 0,
        "an unreachable source is not a command failure"
    );
    let value = envelope(&output);
    let magpie = source(&value, "magpie");
    assert_eq!(magpie["status"], "unavailable");
    let note = magpie["note"].as_str().expect("note");
    assert!(
        note.contains("not running") || note.contains("not reachable"),
        "{note}"
    );
    assert_eq!(magpie["candidates"], serde_json::json!([]));

    let codex = source(&value, "codex");
    assert_eq!(codex["status"], "supported");

    let newapi = source(&value, "newapi");
    assert_eq!(newapi["status"], "unsupported");
    assert_eq!(newapi["note"], "discovery is not supported by this build");
}

// ACC-13
#[test]
fn discover_creates_nothing_on_disk() {
    let home = temp_home();

    let output = discover(home.path(), "http://127.0.0.1:9");

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        !home.path().join("config.toml").exists(),
        "discover must not create a config"
    );
    assert!(
        !home.path().join("secrets.toml").exists(),
        "discover must not create the secret store"
    );
    assert!(
        !home.path().join("cache").exists() && !home.path().join("state").exists(),
        "discover must not create the data layout"
    );
}

// ACC-14
#[test]
fn an_account_free_config_lists_cleanly() {
    let home = temp_home();
    write_config(home.path(), "# nothing yet\n");

    let json = run(home.path(), &["accounts", "list", "--json"]);
    let text = run(home.path(), &["accounts", "list"]);

    assert_eq!(json.code, 0, "stderr: {}", json.stderr);
    assert_eq!(envelope(&json)["schema_version"], 1);
    assert_eq!(envelope(&json)["accounts"], serde_json::json!([]));
    assert_eq!(text.code, 0, "stderr: {}", text.stderr);
    assert!(
        text.stdout.contains("no accounts configured"),
        "{}",
        text.stdout
    );
}
