//! The provider registry, as a caller can observe it.
//!
//! Three things are worth pinning: which ids config validation accepts, what a
//! registered-but-unimplemented provider answers, and that the answer costs no HTTP
//! request. A stub knows its provider's id and nothing about its protocol, so it must
//! not pretend to try — a guessed endpoint here would send a real token somewhere.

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

/// The providers this slice still registers without implementing.
const UNIMPLEMENTED: &[&str] = &["magpie"];

fn now() -> Timestamp {
    "2026-11-14T00:00:00Z".parse().expect("timestamp")
}

/// The same account, attributed to another provider.
fn with_provider(account: &Account, id: &str) -> Account {
    let mut account = account.clone();
    account.provider = ProviderId::new(id);
    account
}

/// One refresh composed the way the CLI composes it: core resolves the credential, the
/// binary's call site hands the account to the registry, the coordinator merges.
fn snapshot_via_cli_path(account: &Account, http: &dyn HttpClient) -> Snapshot {
    let previous = Snapshot::unrefreshed(account);
    match attempt(account, http) {
        Ok(observation) => Snapshot::observed(account, now(), observation),
        Err(failure) => Snapshot::failed(&previous, failure),
    }
}

fn attempt(account: &Account, http: &dyn HttpClient) -> Result<Observation, Failure> {
    let credential = credential::resolve(&account.credential, Path::new(NO_SECRETS), now())?;
    let context = FetchContext {
        http,
        now: now(),
        credential: &credential,
    };
    fetch(account, &context)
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
fn the_five_new_ids_are_all_registered() {
    for id in UNIMPLEMENTED {
        assert!(
            PROVIDER_IDS.contains(id),
            "{id} is missing from the id list config validation reads"
        );
    }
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
fn an_unimplemented_provider_shows_unavailable_and_asks_for_nothing() {
    // The account's credential is real enough to resolve, so the only thing that can
    // stop the refresh is the adapter itself.
    let scenario = Scenario::load("ok-full");

    for id in UNIMPLEMENTED {
        let account = with_provider(&scenario.account(), id);
        let replay = Replay::new(Vec::new());
        let snapshot = snapshot_via_cli_path(&account, &replay);

        assert_eq!(snapshot.status, Status::Unavailable, "{id} status");
        assert_eq!(
            snapshot.status.as_str(),
            "unavailable",
            "{id} printed status"
        );
        assert!(
            snapshot
                .error
                .as_ref()
                .is_some_and(|error| error.message.contains("not implemented")),
            "{id} explained itself as: {:?}",
            snapshot.error
        );
        assert!(
            snapshot.observed_at.is_none(),
            "{id} claims to have observed something"
        );
        assert!(snapshot.windows.is_empty(), "{id} invented windows");
        assert!(
            replay.requests().is_empty(),
            "{id} guessed at an endpoint: {:?}",
            replay.requests()
        );
    }
}

#[test]
fn the_registry_hands_a_stub_account_to_its_own_module() {
    let scenario = Scenario::load("ok-full");
    let account = with_provider(&scenario.account(), "magpie");
    let replay = Replay::new(Vec::new());

    let outcome = registry_fetch(&account, &replay);

    assert_eq!(
        outcome.expect_err("a stub is a failure").status,
        Status::Unavailable
    );
    assert!(replay.requests().is_empty(), "no request for a stub");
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

fn registry_fetch(account: &Account, http: &dyn HttpClient) -> Result<Observation, Failure> {
    let credential = credential::resolve(&account.credential, Path::new(NO_SECRETS), now())?;
    let context = FetchContext {
        http,
        now: now(),
        credential: &credential,
    };
    fetch(account, &context)
}
