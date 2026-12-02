//! The provider registry, as a caller can observe it.
//!
//! Two things are worth pinning: which ids config validation accepts, and that the
//! registry hands each account to its own adapter. Every registered provider has an
//! adapter now, so there is no stub left to answer for.

// The shared replay harness is written for the Codex cases; this file uses part of it.
#[allow(dead_code)]
mod support;

use std::path::Path;

use jiff::Timestamp;
use quorgi_core::config;
use quorgi_core::credential;
use quorgi_core::domain::{Account, Failure, Observation, ProviderId, Snapshot, Status};
use quorgi_providers::http::HttpClient;
use quorgi_providers::{FetchContext, PROVIDER_IDS, fetch};

use support::{Replay, Scenario};

const NO_SECRETS: &str = "/nonexistent/quorgi-test-secrets.toml";
const CONFIG: &str = "/nonexistent/quorgi-test/config.toml";

fn now() -> Timestamp {
    "2026-11-14T00:00:00Z".parse().expect("timestamp")
}

/// The same account, attributed to another provider.
fn with_provider(account: &Account, id: &str) -> Account {
    let mut account = account.clone();
    account.provider = ProviderId::new(id);
    account
}

#[test]
fn config_validation_accepts_every_registered_id() {
    let text: String = PROVIDER_IDS
        .iter()
        .map(|id| format!("[[accounts]]\nid = \"{id}\"\nprovider = \"{id}\"\n\n"))
        .collect();

    let config = config::parse(&text, Path::new(CONFIG), PROVIDER_IDS)
        .expect("every registered id is a provider a config may name");

    let names: Vec<&str> = config
        .accounts
        .iter()
        .map(|account| account.provider.as_str())
        .collect();
    assert_eq!(names, PROVIDER_IDS);
}

#[test]
fn a_config_naming_zai_validates() {
    let text = r#"
[[accounts]]
id = "zai-work"
provider = "zai"
credential = { kind = "env", name = "ZAI_API_KEY" }
"#;

    let config = config::parse(text, Path::new(CONFIG), PROVIDER_IDS).expect("zai is a provider");

    assert_eq!(config.accounts[0].provider.as_str(), "zai");
}

#[test]
fn an_unregistered_id_is_still_rejected_and_the_error_names_the_known_ones() {
    let text = "[[accounts]]\nid = \"a\"\nprovider = \"nonexistent\"\n";

    let error = config::parse(text, Path::new(CONFIG), PROVIDER_IDS).expect_err("unknown id");
    let message = error.to_string();

    assert!(message.contains("nonexistent"), "message: {message}");
    // Every id this build accepts is named, not just the stubbed ones: once the last
    // stub is implemented this assertion must still mean something.
    for id in PROVIDER_IDS {
        let id = *id;
        assert!(message.contains(id), "{id} missing from: {message}");
    }
}

#[test]
fn codex_still_refreshes_through_the_registry() {
    let scenario = Scenario::load("ok-full");
    let account = scenario.account();
    let replay = scenario.replay();

    let observation = registry_fetch(&account, &replay).expect("codex keeps working");

    assert!(!observation.windows.is_empty(), "codex windows are gone");
    assert_eq!(replay.requests().len(), 2, "usage plus reset-card detail");
}

#[test]
fn an_unregistered_account_is_refused_by_the_registry_without_a_request() {
    let scenario = Scenario::load("ok-full");
    let account = with_provider(&scenario.account(), "nonexistent");
    let replay = Replay::new(Vec::new());

    let failure = registry_fetch(&account, &replay).expect_err("no adapter");
    let snapshot = Snapshot::failed(&Snapshot::unrefreshed(&account), failure);

    assert_eq!(snapshot.status, Status::Unavailable);
    assert!(replay.requests().is_empty());
}

#[test]
fn antigravity_discovery_offers_the_cli_in_command_mode_without_a_credential() {
    let home = tempfile::TempDir::new().expect("temp home");
    std::fs::create_dir_all(home.path().join(".gemini").join("antigravity-cli"))
        .expect("the agy config directory");
    let replay = Replay::new(Vec::new());
    let context = quorgi_providers::discover::Context {
        http: &replay,
        home: Some(home.path()),
        codex_home: None,
        magpie_base_url: "http://127.0.0.1:1",
    };

    let report = quorgi_providers::discover::discover(quorgi_providers::antigravity::ID, &context);

    assert_eq!(
        report.availability,
        quorgi_providers::discover::Availability::Supported
    );
    assert_eq!(report.candidates.len(), 1);
    let candidate = &report.candidates[0];
    assert_eq!(candidate.provider, "antigravity");
    assert_eq!(candidate.suggested_id, "antigravity");
    assert_eq!(
        candidate.credential_kind,
        quorgi_core::domain::CredentialKind::None,
        "command mode asks the CLI, which owns its own login"
    );
    assert_eq!(candidate.credential_name, None);
    assert_eq!(
        candidate.options,
        [("mode".to_string(), "command".to_string())],
        "the mode is written down rather than inferred from a credential"
    );
    assert!(replay.requests().is_empty(), "discovery reads no secret");
}

#[test]
fn antigravity_discovery_is_empty_without_the_cli_directory() {
    let home = tempfile::TempDir::new().expect("temp home");
    let replay = Replay::new(Vec::new());
    let context = quorgi_providers::discover::Context {
        http: &replay,
        home: Some(home.path()),
        codex_home: None,
        magpie_base_url: "http://127.0.0.1:1",
    };

    let report = quorgi_providers::discover::discover(quorgi_providers::antigravity::ID, &context);

    assert_eq!(
        report.availability,
        quorgi_providers::discover::Availability::Supported
    );
    assert!(report.candidates.is_empty());
}

fn registry_fetch(account: &Account, http: &dyn HttpClient) -> Result<Observation, Failure> {
    let credential = credential::resolve(&account.credential, Path::new(NO_SECRETS), now())?;
    let context = FetchContext {
        http,
        now: now(),
        credential: &credential,
    };
    fetch(account, &context)
}

#[test]
fn qianwen_discovery_offers_the_cli_keychain_without_reading_it() {
    let home = tempfile::TempDir::new().expect("temp home");
    std::fs::create_dir(home.path().join(".qianwen")).expect("the CLI config directory");
    let replay = Replay::new(Vec::new());
    let context = quorgi_providers::discover::Context {
        http: &replay,
        home: Some(home.path()),
        codex_home: None,
        magpie_base_url: "http://127.0.0.1:1",
    };

    let report = quorgi_providers::discover::discover(quorgi_providers::qianwen::ID, &context);

    assert_eq!(
        report.availability,
        quorgi_providers::discover::Availability::Supported
    );
    assert_eq!(report.candidates.len(), 1);
    let candidate = &report.candidates[0];
    assert_eq!(
        candidate.credential_kind,
        quorgi_core::domain::CredentialKind::Keychain
    );
    assert_eq!(
        candidate.credential_name.as_deref(),
        Some("qianwen-cli/cli_credentials")
    );
    assert_eq!(candidate.suggested_id, "qianwen-personal");
    assert!(replay.requests().is_empty(), "discovery reads no secret");
}

#[test]
fn qianwen_discovery_is_empty_without_the_cli_directory() {
    let home = tempfile::TempDir::new().expect("temp home");
    let replay = Replay::new(Vec::new());
    let context = quorgi_providers::discover::Context {
        http: &replay,
        home: Some(home.path()),
        codex_home: None,
        magpie_base_url: "http://127.0.0.1:1",
    };

    let report = quorgi_providers::discover::discover(quorgi_providers::qianwen::ID, &context);

    assert_eq!(
        report.availability,
        quorgi_providers::discover::Availability::Supported
    );
    assert!(report.candidates.is_empty());
}

#[test]
fn pen_discovery_offers_both_session_files_and_reads_neither() {
    let home = tempfile::TempDir::new().expect("temp home");
    let directory = home.path().join(".pencil");
    std::fs::create_dir(&directory).expect("the pen.dev config directory");
    std::fs::write(
        directory.join("session-desktop.json"),
        "{\"email\":\"a@b.c\",\"token\":\"x\"}",
    )
    .expect("the desktop session");
    std::fs::write(
        directory.join("session-cli.json"),
        "{\"email\":\"a@b.c\",\"token\":\"y\"}",
    )
    .expect("the CLI session");
    let replay = Replay::new(Vec::new());
    let context = quorgi_providers::discover::Context {
        http: &replay,
        home: Some(home.path()),
        codex_home: None,
        magpie_base_url: "http://127.0.0.1:1",
    };

    let report = quorgi_providers::discover::discover(quorgi_providers::pen::ID, &context);

    assert_eq!(
        report.availability,
        quorgi_providers::discover::Availability::Supported
    );
    let ids: Vec<&str> = report
        .candidates
        .iter()
        .map(|candidate| candidate.suggested_id.as_str())
        .collect();
    // Two clients of one account: the backend tells them apart by which file the token
    // came from, so discovery offers both rather than merging them.
    assert_eq!(ids, vec!["pen", "pen-cli"]);
    for candidate in &report.candidates {
        assert_eq!(candidate.provider, "pen");
        assert_eq!(
            candidate.credential_kind,
            quorgi_core::domain::CredentialKind::File
        );
        assert!(candidate.credential_name.is_some());
    }
    assert!(replay.requests().is_empty(), "discovery reads no secret");
}

#[test]
fn pen_discovery_is_empty_without_a_session_file() {
    let home = tempfile::TempDir::new().expect("temp home");
    std::fs::create_dir(home.path().join(".pencil")).expect("the pen.dev config directory");
    let replay = Replay::new(Vec::new());
    let context = quorgi_providers::discover::Context {
        http: &replay,
        home: Some(home.path()),
        codex_home: None,
        magpie_base_url: "http://127.0.0.1:1",
    };

    let report = quorgi_providers::discover::discover(quorgi_providers::pen::ID, &context);

    assert_eq!(
        report.availability,
        quorgi_providers::discover::Availability::Supported
    );
    assert!(report.candidates.is_empty());
}
