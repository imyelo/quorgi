//! The seam an MCP server or any in-process caller needs: accounts, snapshots and a
//! refresh, with no argv, no terminal and no printing.
//!
//! Every test here drives `quorgi` the way a non-CLI surface does: a temporary
//! `QUORGI_HOME`, a key in the secret store, and a stub HTTP client standing in for
//! the network. If a future `get_usage` tool can be written against this test, the
//! layer is doing its job.

use std::fs;

use quorgi::{App, Error, render_list_json};
use quorgi_core::coordinator::Trigger;
use quorgi_core::domain::Status;
use quorgi_core::envelope;
use quorgi_core::paths::Paths;
use quorgi_providers::http::{HttpClient, HttpError, HttpRequest, HttpResponse};

/// The answer DeepSeek's balance endpoint gives, in the shape the adapter reads.
const BALANCE: &str = r#"{"is_available":true,"balance_infos":[
    {"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"}
]}"#;

struct Stub;

impl HttpClient for Stub {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        assert!(
            request.url.ends_with("/user/balance"),
            "one request, at the balance endpoint: {}",
            request.url
        );
        Ok(HttpResponse::new(200, BALANCE))
    }
}

struct Home {
    directory: tempfile::TempDir,
}

impl Home {
    /// A fresh root holding one DeepSeek account whose key lives in the secret store.
    fn with_deepseek_account() -> Self {
        let directory = tempfile::tempdir().expect("temp dir");
        let home = directory.path();

        fs::write(
            home.join("config.toml"),
            "[[accounts]]\nid = \"deepseek-main\"\nprovider = \"deepseek\"\n\
             credential = { kind = \"secret\", name = \"deepseek-main\" }\n",
        )
        .expect("write config");
        fs::write(
            home.join("secrets.toml"),
            "deepseek-main = \"sk-test-key\"\n",
        )
        .expect("write secret store");

        Self { directory }
    }

    fn paths(&self) -> Paths {
        let home = self.directory.path().to_path_buf();
        Paths::from_lookup(|name| (name == "QUORGI_HOME").then(|| home.clone().into()))
    }

    fn app(&self) -> App {
        App::from_paths(&self.paths()).expect("the temporary home reads as a valid config")
    }
}

#[test]
fn a_surface_gets_accounts_freshness_and_an_envelope_without_a_terminal() {
    let home = Home::with_deepseek_account();
    let app = home.app();

    // The account list, and nothing invented: what `list_accounts` answers.
    let accounts = app.accounts(None).expect("the one account is configured");
    assert_eq!(accounts.len(), 1);
    assert_eq!(accounts[0].id.as_str(), "deepseek-main");

    // The read model carries the provider's TTL, so a caller never looks one up.
    let snapshots = app.snapshots(&accounts);
    assert!(snapshots[0].is_none(), "nothing was ever refreshed");

    let entries = app.entries(&accounts, &snapshots);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].ttl_secs, Some(1_800), "DeepSeek's default TTL");
    assert!(entries[0].snapshot.is_none());

    // A refresh through the coordinator, with a stub standing in for the socket.
    let (reports, failed) = app
        .query(
            &accounts,
            Some(&Stub),
            Trigger::Implicit,
            false,
            &mut |_, _| {},
        )
        .expect("one refresh runs");
    assert!(!failed);
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].snapshot.status, Status::Ok);
    assert_eq!(reports[0].label, "deepseek-main");
    assert_eq!(reports[0].ttl_secs, 1_800);
    assert!(
        !reports[0].snapshot.balances.is_empty(),
        "the stub's answer reached the snapshot"
    );

    // The envelope a JSON surface prints is the one the CLI prints: same version,
    // same account key set, built from the same reports.
    let snapshots: Vec<_> = reports
        .iter()
        .map(|report| report.snapshot.clone())
        .collect();
    let json = envelope::render_json_at_with(&snapshots, jiff::Timestamp::now(), |_| {
        Some(reports[0].ttl_secs)
    });
    let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
    assert_eq!(parsed["schema_version"], 4);
    assert_eq!(parsed["accounts"][0]["account"], "deepseek-main");
    assert_eq!(parsed["accounts"][0]["stale"], false);

    // The refresh wrote a snapshot, so the next cached read sees it without a socket.
    let cached = app.snapshots(&accounts);
    assert!(cached[0].is_some(), "the coordinator stored the answer");
    let (reports, _) = app
        .query(&accounts, None, Trigger::Implicit, false, &mut |_, _| {})
        .expect("a cached read answers");
    assert_eq!(reports[0].snapshot.status, Status::Ok);

    // Fresh data asks for nobody's refresh: the tab bar's one implicit query is a
    // no-op here, and an MCP server gets the same answer.
    let snapshots = app.snapshots(&accounts);
    assert!(
        app.pending_refreshes(&accounts, &snapshots, jiff::Timestamp::now(),)
            .is_empty(),
        "fresh data is answered from disk"
    );
}

#[test]
fn a_named_account_that_is_not_configured_names_the_ones_that_are() {
    let home = Home::with_deepseek_account();
    let app = home.app();

    let error = app.accounts(Some("codex")).expect_err("no such account");

    assert_eq!(
        error,
        Error::UnknownAccount {
            id: "codex".to_string(),
            known: vec!["deepseek-main".to_string()],
        }
    );
    assert_eq!(
        error.to_string(),
        "unknown account \"codex\"; configured accounts: deepseek-main"
    );
}

#[test]
fn an_unreadable_configuration_is_a_value_a_surface_can_word() {
    let directory = tempfile::tempdir().expect("temp dir");
    fs::write(
        directory.path().join("config.toml"),
        "not = toml = at all\n",
    )
    .expect("write broken config");
    let home = directory.path().to_path_buf();
    let paths = Paths::from_lookup(|name| (name == "QUORGI_HOME").then(|| home.clone().into()));

    let problem = match App::from_paths(&paths) {
        Ok(_) => panic!("a broken config has to be reported"),
        Err(problem) => problem,
    };

    assert_eq!(problem.short(), "invalid config");
    assert_eq!(problem.fix(), "quorgi doctor");
    assert_eq!(problem.verb(), "doctor");
}

#[test]
fn a_missing_configuration_is_an_empty_account_list_not_a_failure() {
    let directory = tempfile::tempdir().expect("temp dir");
    let home = directory.path().to_path_buf();
    let paths = Paths::from_lookup(|name| (name == "QUORGI_HOME").then(|| home.clone().into()));

    let app = App::from_paths(&paths).expect("a fresh install has no config, and that is fine");

    assert!(!app.config_present);
    assert_eq!(app.config_path, paths.config_file());
    assert!(
        app.accounts(None)
            .expect("no accounts to refuse")
            .is_empty()
    );
}

#[test]
fn the_account_list_names_every_configured_account_enabled_or_not() {
    let directory = tempfile::tempdir().expect("temp dir");
    let home = directory.path();
    fs::write(
        home.join("config.toml"),
        "[[accounts]]\nid = \"deepseek-main\"\nprovider = \"deepseek\"\n\
         credential = { kind = \"secret\", name = \"deepseek-main\" }\n\
         [[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\nenabled = false\n\
         credential = { kind = \"file\", name = \"/Users/me/.codex/auth.json\" }\n",
    )
    .expect("write config");
    let root = home.to_path_buf();
    let paths = Paths::from_lookup(|name| (name == "QUORGI_HOME").then(|| root.clone().into()));

    let app = App::from_paths(&paths).expect("a valid config");

    let views = app.account_views();
    assert_eq!(views.len(), 2, "a disabled account is still configured");
    assert_eq!(views[0].id, "deepseek-main");
    assert!(views[0].enabled);
    assert_eq!(views[1].id, "codex-work");
    assert!(!views[1].enabled);
    assert_eq!(
        app.accounts(None).expect("the enabled accounts").len(),
        1,
        "asking still skips a disabled account"
    );

    let json: serde_json::Value =
        serde_json::from_str(&render_list_json(&views)).expect("valid JSON");
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["accounts"][0]["id"], "deepseek-main");
    assert_eq!(json["accounts"][0]["credential"]["kind"], "secret");
    assert_eq!(json["accounts"][1]["enabled"], false);
}

#[test]
fn the_envelope_json_judges_each_account_against_its_own_ttl() {
    let home = Home::with_deepseek_account();
    let app = home.app();
    let accounts = app.accounts(None).expect("the one account is configured");
    let (reports, _) = app
        .query(
            &accounts,
            Some(&Stub),
            Trigger::Implicit,
            false,
            &mut |_, _| {},
        )
        .expect("one refresh runs");

    // Two hours after the observation: past DeepSeek's 1800 s TTL, so a mapping that
    // lost the TTL would still say the data is fresh. The two hours are counted from
    // the snapshot's own `observed_at`: counted from a second reading of the clock, a
    // refresh that straddled a second boundary read 7201.
    let snapshots: Vec<_> = reports
        .iter()
        .map(|report| report.snapshot.clone())
        .collect();
    let observed = snapshots[0]
        .observed_at
        .expect("the refresh observed the account");
    let later = observed
        .checked_add(jiff::SignedDuration::from_secs(7_200))
        .expect("two hours is a fine instant");
    let by_hand = envelope::render_json_at_with(&snapshots, later, |snapshot| {
        reports
            .iter()
            .find(|report| report.snapshot.account == snapshot.account)
            .map(|report| report.ttl_secs)
    });

    let json = quorgi::envelope_json_at(&reports, later);
    assert_eq!(json, by_hand, "one mapping, written once");
    let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
    assert_eq!(parsed["accounts"][0]["stale"], true);
    assert_eq!(parsed["accounts"][0]["age_secs"], 7_200);
    assert_eq!(
        quorgi::envelope_json_at(&[], later),
        "{\"schema_version\":4,\"accounts\":[]}",
        "no reports is an empty envelope, not an error"
    );
}
