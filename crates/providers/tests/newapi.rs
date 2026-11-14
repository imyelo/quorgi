//! NewAPI adapter behaviour against synthetic fixture responses.
//!
//! Every fixture under `tests/fixtures/newapi-*` is synthetic: no site is configured
//! yet and nothing here was captured from one. Each `meta.toml` says so, and a test
//! checks the marker is still there. What these cases pin is the contract the ticket
//! states — two endpoints, `Bearer` plus `New-Api-User` when the account knows an id,
//! `quota / quota_per_unit`, a refusal hidden under HTTP 200, no windows, and two sites
//! that cannot answer for each other — not the numbers of any real account.
//!
//! Each case composes a refresh the way the CLI does: a resolved credential, the
//! adapter's fetch, and the coordinator's merge reproduced with [`Snapshot::observed`]
//! / [`Snapshot::failed`], so the assertions read the stored answer rather than a
//! half-built one. The multi-site case goes one step further and writes both answers
//! through [`SnapshotStore`], because "one file per account" is where isolation has to
//! hold.
//!
//! # Live smoke — waiting for the owner to name a site
//!
//! **Not run, and not runnable from here: no instance is configured and no call is
//! authorised.** When the owner provides a site URL, a key and its numeric user id,
//! one refresh should confirm, in order of how much would change:
//!
//! - that `GET {base}/api/user/self` answers `data.quota` with `Authorization: Bearer
//!   <key>` plus `New-Api-User: <id>`, and whether either header alone is enough;
//! - that `GET {base}/api/status` is public and names `quota_per_unit`, and whether it
//!   also carries a currency code — this adapter reads `currency` / `currency_code`
//!   and otherwise says USD;
//! - that `quota / quota_per_unit` equals the amount the site's own dashboard shows;
//! - the wording of a refusal delivered under HTTP 200, so the classifier's markers
//!   can be corrected against real text;
//! - what a key with no quota left answers, which decides whether "额度已用尽" should
//!   stay `unavailable`;
//! - whether a wrong `New-Api-User` really answers 403, which is why 403 is read as a
//!   credential fault rather than a site fault.

use std::path::Path;
use std::sync::Mutex;

use jiff::Timestamp;
use quorgi_core::credential::ResolvedCredential;
use quorgi_core::domain::{
    Account, AccountId, Balance, CredentialKind, CredentialRef, Failure, Observation, ProviderId,
    Snapshot, Status, Unit,
};
use quorgi_core::store::SnapshotStore;
use quorgi_providers::FetchContext;
use quorgi_providers::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
use quorgi_providers::newapi;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
const API_KEY: &str = "synthetic-newapi-key";
const USER_ID: &str = "42";
const SITE_A: &str = "https://site-a.example.com";
const SITE_B: &str = "https://site-b.example.com";

fn now() -> Timestamp {
    "2026-11-14T00:00:00Z".parse().expect("timestamp")
}

fn self_url(base: &str) -> String {
    format!("{base}/api/user/self")
}

fn status_url(base: &str) -> String {
    format!("{base}/api/status")
}

// ---------------------------------------------------------------- fixtures

/// One response a site gives: which path, and what it answers with.
struct Route {
    path: String,
    status: u16,
    body: Vec<u8>,
}

/// A synthetic site: its recorded answers and the provenance its `meta.toml` declares.
struct Site {
    routes: Vec<Route>,
    synthetic: bool,
    shape: String,
}

impl Site {
    fn load(name: &str) -> Self {
        let directory = Path::new(FIXTURES).join(name);
        let meta = std::fs::read_to_string(directory.join("meta.toml"))
            .unwrap_or_else(|error| panic!("reading {name}/meta.toml: {error}"));

        let mut routes: Vec<Route> = Vec::new();
        let mut synthetic = false;
        let mut shape = String::new();

        for line in meta.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line == "[[response]]" {
                routes.push(Route {
                    path: String::new(),
                    status: 200,
                    body: Vec::new(),
                });
                continue;
            }

            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches('"');

            match key.trim() {
                "synthetic" => synthetic = value == "true",
                "shape" => shape = value.to_string(),
                "path" => {
                    routes
                        .last_mut()
                        .unwrap_or_else(|| panic!("{name}: path outside a response"))
                        .path = value.to_string();
                }
                "status" => {
                    let status = value
                        .parse()
                        .unwrap_or_else(|_| panic!("{name}: unreadable status {value}"));
                    routes
                        .last_mut()
                        .unwrap_or_else(|| panic!("{name}: status outside a response"))
                        .status = status;
                }
                "body" => {
                    let body = std::fs::read(directory.join(value))
                        .unwrap_or_else(|error| panic!("reading {name}/{value}: {error}"));
                    routes
                        .last_mut()
                        .unwrap_or_else(|| panic!("{name}: body outside a response"))
                        .body = body;
                }
                _ => {}
            }
        }

        assert!(!routes.is_empty(), "{name} queues no response at all");

        Self {
            routes,
            synthetic,
            shape,
        }
    }

    /// The site's answers, addressed at `base` rather than at the fixture's own name.
    fn wire(&self, base: &str) -> Wire {
        Wire::new().with_site(self, base)
    }
}

// ---------------------------------------------------------------- replay

/// A client that answers by URL and remembers what it was asked.
///
/// Routing by URL rather than by queue position is what makes the multi-site case a
/// proof: an answer meant for one site cannot arrive at the other, and a request to a
/// path the site does not serve fails the refresh instead of silently replaying.
struct Wire {
    routes: Vec<(String, Result<HttpResponse, HttpError>)>,
    requests: Mutex<Vec<HttpRequest>>,
}

impl Wire {
    fn new() -> Self {
        Self {
            routes: Vec::new(),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn route(mut self, url: impl Into<String>, status: u16, body: impl Into<Vec<u8>>) -> Self {
        self.routes
            .push((url.into(), Ok(HttpResponse::new(status, body))));
        self
    }

    /// Adds every answer one synthetic site has, addressed at `base`.
    fn with_site(mut self, site: &Site, base: &str) -> Self {
        for route in &site.routes {
            self = self.route(
                format!("{base}{}", route.path),
                route.status,
                route.body.clone(),
            );
        }
        self
    }

    fn failing(mut self, url: impl Into<String>, error: HttpError) -> Self {
        self.routes.push((url.into(), Err(error)));
        self
    }

    fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().expect("requests lock").clone()
    }

    fn urls(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|request| request.url.clone())
            .collect()
    }
}

impl HttpClient for Wire {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.clone());

        match self
            .routes
            .iter()
            .find(|(url, _)| *url == request.url)
            .map(|(_, answer)| answer)
        {
            Some(answer) => answer.clone(),
            None => Err(HttpError::Transport(format!(
                "no route for {}",
                request.url
            ))),
        }
    }
}

// ---------------------------------------------------------------- the account

fn account(id: &str, base: &str) -> Account {
    let mut options = toml_edit::Table::new();
    options.insert("base_url", toml_edit::value(base.to_string()));
    options.insert("user_id", toml_edit::value(USER_ID.to_string()));

    Account {
        id: AccountId::new(id),
        provider: ProviderId::new("newapi"),
        label: id.to_string(),
        credential: CredentialRef {
            kind: CredentialKind::None,
            name: None,
        },
        options,
        enabled: true,
    }
}

fn credential() -> ResolvedCredential {
    ResolvedCredential {
        access_token: Some(API_KEY.to_string()),
        account_id: None,
    }
}

fn refresh_with(
    account: &Account,
    credential: &ResolvedCredential,
    http: &dyn HttpClient,
) -> Result<Observation, Failure> {
    newapi::fetch(
        account,
        &FetchContext {
            http,
            now: now(),
            credential,
        },
    )
}

/// One refresh of the fixture site, plus the requests it actually made.
fn run(name: &str) -> (Result<Observation, Failure>, Wire) {
    let wire = Site::load(name).wire(SITE_A);
    let outcome = refresh_with(&account("newapi-work", SITE_A), &credential(), &wire);
    (outcome, wire)
}

fn observation(name: &str) -> Observation {
    run(name)
        .0
        .unwrap_or_else(|failure| panic!("{name} must normalise: {failure:?}"))
}

fn failure(name: &str) -> (Failure, Wire) {
    let (outcome, wire) = run(name);
    let failure = outcome.expect_err("the fixture is a failure");
    (failure, wire)
}

fn balance(observation: &Observation) -> &Balance {
    observation.balances.first().expect("a balance")
}

/// The snapshot the coordinator would store for one attempt.
fn merged(account: &Account, credential: &ResolvedCredential, http: &dyn HttpClient) -> Snapshot {
    let previous = Snapshot::unrefreshed(account);
    match refresh_with(account, credential, http) {
        Ok(observation) => Snapshot::observed(account, now(), observation),
        Err(failure) => Snapshot::failed(&previous, failure),
    }
}

fn error_message(snapshot: &Snapshot) -> &str {
    &snapshot.error.as_ref().expect("an error").message
}

// NEW-01
#[test]
fn a_healthy_site_becomes_one_prepaid_balance_and_no_windows() {
    let (outcome, wire) = run("newapi-ok");
    let observation = outcome.expect("a healthy body is an answer");

    assert_eq!(
        balance(&observation),
        &Balance {
            value: 5.0,
            unit: Unit::Usd {
                currency: "USD".to_string()
            },
        },
        "2500000 quota at 500000 per unit is five dollars"
    );
    assert!(
        observation.windows.is_empty(),
        "NewAPI reports no window, and one is not fabricated"
    );
    assert!(observation.plan.is_none(), "the account record has no plan");
    assert!(observation.reset_cards.is_none());
    assert!(observation.source_time.is_none());
    assert_eq!(wire.requests().len(), 2, "one refresh is two requests");
}

// NEW-02
#[test]
fn the_account_request_carries_the_bearer_key_and_the_user_id_and_status_carries_neither() {
    let (_, wire) = run("newapi-ok");
    let requests = wire.requests();

    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].url, self_url(SITE_A));
    assert_eq!(
        requests[0].header_value("Authorization"),
        Some("Bearer synthetic-newapi-key")
    );
    assert_eq!(requests[0].header_value("New-Api-User"), Some(USER_ID));
    assert_eq!(requests[0].header_value("Accept"), Some("application/json"));
    assert!(
        requests[0]
            .header_value("User-Agent")
            .is_some_and(|agent| agent.starts_with("quorgi/")),
        "headers: {:?}",
        requests[0].headers
    );

    assert_eq!(requests[1].url, status_url(SITE_A));
    assert_eq!(
        requests[1].header_value("Authorization"),
        None,
        "the public status endpoint is not sent the key"
    );
    assert_eq!(requests[1].header_value("New-Api-User"), None);
}

// NEW-03
#[test]
fn a_missing_base_url_is_misconfigured_before_any_request() {
    let wire = Site::load("newapi-ok").wire(SITE_A);
    let mut without_base = account("newapi-work", SITE_A);
    without_base.options.remove("base_url");

    let failure = refresh_with(&without_base, &credential(), &wire).expect_err("no site");

    assert_eq!(failure.status, Status::Misconfigured);
    assert!(failure.message.contains("base_url"), "{}", failure.message);
    assert!(
        wire.requests().is_empty(),
        "a self-hosted site has no default address to guess"
    );

    // A blank value is the same as none.
    let mut blank = account("newapi-work", SITE_A);
    blank.options.insert("base_url", toml_edit::value("   "));
    let wire = Site::load("newapi-ok").wire(SITE_A);
    let failure = refresh_with(&blank, &credential(), &wire).expect_err("blank site");
    assert_eq!(failure.status, Status::Misconfigured);
    assert!(wire.requests().is_empty());
}

// NEW-04
#[test]
fn a_missing_or_blank_key_is_misconfigured_before_any_request() {
    let account = account("newapi-work", SITE_A);
    let wire = Site::load("newapi-ok").wire(SITE_A);

    let none = ResolvedCredential {
        access_token: None,
        account_id: None,
    };
    let failure = refresh_with(&account, &none, &wire).expect_err("no key");
    assert_eq!(failure.status, Status::Misconfigured);
    assert!(failure.message.contains("API key"), "{}", failure.message);
    assert!(wire.requests().is_empty());

    for blank in ["", "   ", "\n"] {
        let credential = ResolvedCredential {
            access_token: Some(blank.to_string()),
            account_id: None,
        };
        let wire = Site::load("newapi-ok").wire(SITE_A);
        let failure = refresh_with(&account, &credential, &wire).expect_err("blank key");
        assert_eq!(failure.status, Status::Misconfigured, "{blank:?}");
        assert!(wire.requests().is_empty(), "{blank:?} was sent");
    }
}

// NEW-05
#[test]
fn a_missing_user_id_still_refreshes_and_sends_no_header() {
    let wire = Site::load("newapi-ok").wire(SITE_A);
    let mut without_id = account("newapi-work", SITE_A);
    without_id.options.remove("user_id");

    let observation = refresh_with(&without_id, &credential(), &wire)
        .expect("a site that never wanted the header is not misconfigured");

    assert_eq!(balance(&observation).value, 5.0);
    assert_eq!(wire.requests().len(), 2, "both endpoints are still asked");

    let requests = wire.requests();
    assert_eq!(
        requests[0].header_value("New-Api-User"),
        None,
        "no id was configured, so no id is invented"
    );
    assert_eq!(
        requests[0].header_value("Authorization"),
        Some("Bearer synthetic-newapi-key"),
        "the key still travels: only the optional header is gone"
    );
    assert_eq!(requests[1].header_value("New-Api-User"), None);
}

// NEW-23
#[test]
fn a_401_without_a_user_id_says_that_the_option_may_be_needed() {
    let mut without_id = account("newapi-work", SITE_A);
    without_id.options.remove("user_id");
    let wire = Site::load("newapi-401").wire(SITE_A);

    let refused = refresh_with(&without_id, &credential(), &wire).expect_err("401");

    assert_eq!(refused.status, Status::Unauthenticated);
    assert!(
        refused.message.contains("options.user_id"),
        "the one thing a person can change is named: {}",
        refused.message
    );
    assert!(
        refused.message.contains("invalid access token"),
        "the provider's own words survive the hint: {}",
        refused.message
    );
    assert!(
        refused.message.chars().count() <= 200,
        "{}",
        refused.message
    );
    assert!(!refused.message.contains(API_KEY), "{}", refused.message);
    assert_eq!(
        wire.requests().len(),
        1,
        "the hint is added to the refusal, not to a second request"
    );

    // With an id configured the same 401 says nothing about the option: the hint would
    // be noise, because the header did travel.
    let (with_id, _) = failure("newapi-401");
    assert_eq!(with_id.status, Status::Unauthenticated);
    assert!(
        !with_id.message.contains("options.user_id"),
        "{}",
        with_id.message
    );

    // A refusal that is not about the credential earns no hint either: a 5xx is not
    // fixed by a config option.
    let wire = Wire::new()
        .route(self_url(SITE_A), 500, "<html>internal error</html>")
        .route(status_url(SITE_A), 200, "{}");
    let unavailable = refresh_with(&without_id, &credential(), &wire).expect_err("500");
    assert_eq!(unavailable.status, Status::Unavailable);
    assert!(
        !unavailable.message.contains("options.user_id"),
        "{}",
        unavailable.message
    );
}

// NEW-06
#[test]
fn the_user_id_comes_from_the_account_option_then_from_the_credential() {
    let wire = Site::load("newapi-ok").wire(SITE_A);

    // The account's own option wins over the credential's id: it is what was written
    // for this site.
    let mut account = account("newapi-work", SITE_A);
    account.options.insert("user_id", toml_edit::value(7));
    let credential = ResolvedCredential {
        access_token: Some(API_KEY.to_string()),
        account_id: Some("99".to_string()),
    };
    refresh_with(&account, &credential, &wire).expect("healthy body");
    assert_eq!(wire.requests()[0].header_value("New-Api-User"), Some("7"));

    // The option's value is sent as written; a string id is as valid as an integer.
    account.options.insert("user_id", toml_edit::value("007"));
    let wire = Site::load("newapi-ok").wire(SITE_A);
    refresh_with(&account, &credential, &wire).expect("healthy body");
    assert_eq!(wire.requests()[0].header_value("New-Api-User"), Some("007"));

    // Without the option, the credential's account id answers.
    account.options.remove("user_id");
    let wire = Site::load("newapi-ok").wire(SITE_A);
    refresh_with(&account, &credential, &wire).expect("healthy body");
    assert_eq!(wire.requests()[0].header_value("New-Api-User"), Some("99"));
}

// NEW-07
#[test]
fn a_refusal_under_http_200_is_classified_by_its_message() {
    let (failure, wire) = failure("newapi-success-false");

    assert_eq!(
        failure.status,
        Status::Unauthenticated,
        "the envelope says the credential was not accepted, whatever HTTP said"
    );
    assert!(failure.message.contains("HTTP 200"), "{}", failure.message);
    assert!(failure.message.contains("无权"), "{}", failure.message);
    assert!(
        failure.message.chars().count() <= 200,
        "{}",
        failure.message
    );
    assert!(!failure.message.contains(API_KEY), "{}", failure.message);
    assert_eq!(
        wire.requests().len(),
        1,
        "a refused account record is not followed by a status request"
    );
}

// NEW-08
#[test]
fn a_site_that_states_no_divisor_fails_rather_than_inventing_a_balance() {
    let wire = Site::load("newapi-no-quota-per-unit").wire(SITE_A);
    let account = account("newapi-work", SITE_A);
    let snapshot = merged(&account, &credential(), &wire);

    assert_eq!(
        snapshot.status,
        Status::Unavailable,
        "a quota with no divisor is not a money amount"
    );
    let message = error_message(&snapshot);
    assert!(
        message.contains("quota_per_unit"),
        "the field that is missing is named: {message}"
    );
    assert_eq!(
        wire.requests().len(),
        2,
        "both endpoints were asked before the answer was called unusable"
    );
    assert!(
        snapshot.balances.is_empty(),
        "no balance is stored from an unconvertible quota"
    );
}

// NEW-09
#[test]
fn two_sites_answer_independently_and_store_separate_snapshots() {
    let site_a = Site::load("newapi-site-a");
    let site_b = Site::load("newapi-site-b");

    // One client serves both sites by URL, so an answer addressed to one site cannot
    // reach the other: a crossed request would have no route at all.
    let wire = site_a.wire(SITE_A).with_site(&site_b, SITE_B);

    let account_a = account("newapi-site-a", SITE_A);
    let account_b = account("newapi-site-b", SITE_B);
    let snapshot_a = merged(&account_a, &credential(), &wire);
    let snapshot_b = merged(&account_b, &credential(), &wire);

    assert_eq!(snapshot_a.status, Status::Ok, "{:?}", snapshot_a.error);
    assert_eq!(snapshot_b.status, Status::Ok, "{:?}", snapshot_b.error);

    assert_eq!(
        snapshot_a.balances,
        vec![Balance {
            value: 1.5,
            unit: Unit::Usd {
                currency: "USD".to_string()
            },
        }],
        "750000 quota at 500000 per unit"
    );
    assert_eq!(
        snapshot_b.balances,
        vec![Balance {
            value: 1.2,
            unit: Unit::Usd {
                currency: "CNY".to_string()
            },
        }],
        "120000 quota at 100000 per unit, in the currency that site names"
    );

    let urls = wire.urls();
    assert_eq!(urls.len(), 4, "two requests per site: {urls:?}");
    assert!(
        urls[0].starts_with(SITE_A) && urls[1].starts_with(SITE_A),
        "site a was asked only at its own base: {urls:?}"
    );
    assert!(
        urls[2].starts_with(SITE_B) && urls[3].starts_with(SITE_B),
        "site b was asked only at its own base: {urls:?}"
    );

    // The snapshot store keeps one file per account; writing both must leave each
    // with its own numbers.
    let directory = tempfile::TempDir::new().expect("temp dir");
    let store = SnapshotStore::new(directory.path());
    store.save(&snapshot_a).expect("site a snapshot");
    store.save(&snapshot_b).expect("site b snapshot");

    assert_ne!(
        store.path(&account_a.id),
        store.path(&account_b.id),
        "one provider, two accounts, two files"
    );
    let stored_a = store.load(&account_a.id).expect("site a is stored");
    let stored_b = store.load(&account_b.id).expect("site b is stored");
    assert_eq!(stored_a.account, account_a.id);
    assert_eq!(stored_b.account, account_b.id);
    assert_eq!(
        stored_a.balances.first().map(|balance| balance.value),
        Some(1.5)
    );
    assert_eq!(
        stored_b.balances.first().map(|balance| balance.value),
        Some(1.2)
    );
    assert_eq!(
        stored_b
            .balances
            .first()
            .map(|balance| balance.unit.clone()),
        Some(Unit::Usd {
            currency: "CNY".to_string()
        })
    );
}

// NEW-10
#[test]
fn a_401_is_unauthenticated_and_never_echoes_the_key() {
    let (failure, wire) = failure("newapi-401");

    assert_eq!(failure.status, Status::Unauthenticated);
    assert_eq!(wire.requests().len(), 1);
    assert!(failure.message.contains("401"), "{}", failure.message);
    assert!(
        failure.message.contains("invalid access token"),
        "{}",
        failure.message
    );
    assert!(!failure.message.contains(API_KEY), "{}", failure.message);

    let account = account("newapi-work", SITE_A);
    let wire = Site::load("newapi-401").wire(SITE_A);
    let json = serde_json::to_string(&merged(&account, &credential(), &wire)).expect("json");
    assert!(!json.contains(API_KEY), "{json}");
}

// NEW-11
#[test]
fn a_403_is_the_credentials_fault_not_the_sites() {
    let (failure, wire) = failure("newapi-403");

    assert_eq!(
        failure.status,
        Status::Unauthenticated,
        "NewAPI answers 403 when the user id does not match the key"
    );
    assert!(failure.message.contains("403"), "{}", failure.message);
    assert!(
        failure.message.contains("New-Api-User"),
        "the provider's own words survive: {}",
        failure.message
    );
    assert_eq!(wire.requests().len(), 1);
}

// NEW-12
#[test]
fn a_429_is_rate_limited_and_retry_after_is_not_data() {
    let wire = Wire::new()
        .route(
            self_url(SITE_A),
            429,
            r#"{"success":false,"message":"too many requests"}"#,
        )
        .route(status_url(SITE_A), 200, "{}");
    let failure =
        refresh_with(&account("newapi-work", SITE_A), &credential(), &wire).expect_err("429");

    assert_eq!(failure.status, Status::RateLimited);
    assert!(failure.message.contains("429"), "{}", failure.message);
    assert!(
        !failure.message.to_ascii_lowercase().contains("retry-after"),
        "a header must never become data: {}",
        failure.message
    );
    assert_eq!(wire.requests().len(), 1);
}

// NEW-13
#[test]
fn a_500_is_unavailable_with_the_providers_own_words() {
    let wire = Wire::new()
        .route(self_url(SITE_A), 500, "<html>internal error</html>")
        .route(status_url(SITE_A), 200, "{}");
    let failure =
        refresh_with(&account("newapi-work", SITE_A), &credential(), &wire).expect_err("500");

    assert_eq!(failure.status, Status::Unavailable);
    assert!(failure.message.contains("HTTP 500"), "{}", failure.message);
    assert!(
        failure.message.contains("internal error"),
        "{}",
        failure.message
    );
    assert!(
        failure.message.chars().count() <= 200,
        "{}",
        failure.message
    );
}

// NEW-14
#[test]
fn a_timeout_is_unavailable_and_does_not_leak_the_key() {
    let wire = Wire::new()
        .failing(self_url(SITE_A), HttpError::Timeout)
        .route(status_url(SITE_A), 200, "{}");
    let failure =
        refresh_with(&account("newapi-work", SITE_A), &credential(), &wire).expect_err("timeout");

    assert_eq!(failure.status, Status::Unavailable);
    assert_eq!(failure.message, "request timed out");
    assert!(!failure.message.contains(API_KEY));
    assert_eq!(wire.requests().len(), 1);
}

// NEW-22
#[test]
fn a_payload_at_the_root_is_read_as_well_as_one_under_data() {
    // Which of the two a site uses is not documented; reading both is cheaper than
    // guessing, and a wrong guess would cost the whole answer.
    let wire = Wire::new()
        .route(self_url(SITE_A), 200, r#"{"success":true,"quota":500000}"#)
        .route(
            status_url(SITE_A),
            200,
            r#"{"success":true,"quota_per_unit":100000}"#,
        );
    let observation = refresh_with(&account("newapi-work", SITE_A), &credential(), &wire)
        .expect("a root payload is still an answer");

    assert_eq!(
        balance(&observation),
        &Balance {
            value: 5.0,
            unit: Unit::Usd {
                currency: "USD".to_string()
            },
        }
    );
}

// NEW-15
#[test]
fn numbers_sent_as_strings_are_read_as_numbers() {
    let observation = observation("newapi-string-numbers");

    assert_eq!(
        balance(&observation),
        &Balance {
            value: 3.0,
            unit: Unit::Usd {
                currency: "USD".to_string()
            },
        },
        "1500000 / \"500000\" is three dollars, and a string success is still true"
    );
}

// NEW-16
#[test]
fn a_body_that_is_not_json_is_unavailable_and_does_not_quote_the_page() {
    let wire = Wire::new()
        .route(self_url(SITE_A), 200, "<html>maintenance</html>")
        .route(status_url(SITE_A), 200, "{}");
    let failure =
        refresh_with(&account("newapi-work", SITE_A), &credential(), &wire).expect_err("not json");

    assert_eq!(failure.status, Status::Unavailable);
    assert!(
        failure.message.contains("malformed JSON"),
        "{}",
        failure.message
    );
    assert!(
        !failure.message.contains("maintenance"),
        "{}",
        failure.message
    );
    assert_eq!(wire.requests().len(), 1);
}

// NEW-17
#[test]
fn an_unreadable_quota_is_unknown_not_a_fabricated_balance() {
    let wire = Wire::new()
        .route(
            self_url(SITE_A),
            200,
            r#"{"success":true,"data":{"quota":"n/a"}}"#,
        )
        .route(
            status_url(SITE_A),
            200,
            r#"{"success":true,"data":{"quota_per_unit":500000}}"#,
        );
    let snapshot = merged(&account("newapi-work", SITE_A), &credential(), &wire);

    assert_eq!(snapshot.status, Status::Unavailable);
    assert!(
        snapshot.balances.is_empty(),
        "one unreadable value is not zero"
    );
    assert!(
        error_message(&snapshot).contains("no quota"),
        "{}",
        error_message(&snapshot)
    );
    assert_eq!(
        wire.requests().len(),
        1,
        "the status endpoint is not asked for a balance that cannot exist"
    );
}

// NEW-18
#[test]
fn a_zero_or_negative_divisor_is_not_used() {
    for divisor in [
        serde_json::json!(0),
        serde_json::json!(-500000),
        serde_json::json!("n/a"),
    ] {
        let status_body =
            serde_json::json!({"success": true, "data": {"quota_per_unit": divisor}}).to_string();
        let wire = Wire::new()
            .route(
                self_url(SITE_A),
                200,
                r#"{"success":true,"data":{"quota":2500000}}"#,
            )
            .route(status_url(SITE_A), 200, status_body);

        let failure = refresh_with(&account("newapi-work", SITE_A), &credential(), &wire)
            .expect_err("an unusable divisor");

        assert_eq!(failure.status, Status::Unavailable, "{divisor}");
        assert!(
            failure.message.contains("quota_per_unit"),
            "{divisor}: {}",
            failure.message
        );
    }
}

// NEW-19
#[test]
fn one_site_failing_leaves_the_other_sites_snapshot_alone() {
    let wire = Site::load("newapi-401")
        .wire(SITE_A)
        .route(
            self_url(SITE_B),
            200,
            r#"{"success":true,"data":{"id":33,"quota":120000}}"#,
        )
        .route(
            status_url(SITE_B),
            200,
            r#"{"success":true,"data":{"quota_per_unit":100000,"currency":"CNY"}}"#,
        );

    let account_a = account("newapi-site-a", SITE_A);
    let account_b = account("newapi-site-b", SITE_B);
    let snapshot_a = merged(&account_a, &credential(), &wire);
    let snapshot_b = merged(&account_b, &credential(), &wire);

    assert_eq!(snapshot_a.status, Status::Unauthenticated);
    assert_eq!(snapshot_b.status, Status::Ok);

    let directory = tempfile::TempDir::new().expect("temp dir");
    let store = SnapshotStore::new(directory.path());
    store.save(&snapshot_b).expect("site b snapshot");
    store.save(&snapshot_a).expect("site a snapshot");

    let stored_b = store.load(&account_b.id).expect("site b is stored");
    assert_eq!(
        stored_b.balances,
        vec![Balance {
            value: 1.2,
            unit: Unit::Usd {
                currency: "CNY".to_string()
            },
        }],
        "the healthy site kept its numbers while the other one failed"
    );
    let stored_a = store.load(&account_a.id).expect("site a is stored");
    assert!(
        stored_a.balances.is_empty(),
        "the failed site invented nothing"
    );
}

// NEW-20
#[test]
fn a_status_refusal_under_http_200_is_a_failure() {
    let wire = Wire::new()
        .route(
            self_url(SITE_A),
            200,
            r#"{"success":true,"data":{"quota":2500000}}"#,
        )
        .route(
            status_url(SITE_A),
            200,
            r#"{"success":false,"message":"未登录，请先登录"}"#,
        );
    let failure =
        refresh_with(&account("newapi-work", SITE_A), &credential(), &wire).expect_err("refused");

    assert_eq!(failure.status, Status::Unauthenticated);
    assert!(failure.message.contains("HTTP 200"), "{}", failure.message);
    assert!(failure.message.contains("未登录"), "{}", failure.message);
    assert_eq!(wire.requests().len(), 2);
}

// NEW-21
#[test]
fn a_balance_that_would_not_serialise_is_refused() {
    let wire = Wire::new()
        .route(
            self_url(SITE_A),
            200,
            r#"{"success":true,"data":{"quota":1e308}}"#,
        )
        .route(
            status_url(SITE_A),
            200,
            r#"{"success":true,"data":{"quota_per_unit":1e-300}}"#,
        );
    let snapshot = merged(&account("newapi-work", SITE_A), &credential(), &wire);

    assert_eq!(snapshot.status, Status::Unavailable);
    assert!(
        error_message(&snapshot).contains("finite"),
        "an infinite f64 cannot be written to a snapshot: {}",
        error_message(&snapshot)
    );
    assert!(snapshot.balances.is_empty());
}

// The adapter's own defaults, observed through the registry-facing helper.
#[test]
fn the_registered_limits_are_the_adapter_defaults() {
    let defaults = quorgi_providers::limits(newapi::ID, None).expect("registered");

    assert_eq!(defaults.min_interval_secs, 600);
    assert_eq!(defaults.ttl_secs, 1_800);
}

#[test]
fn every_newapi_fixture_declares_itself_synthetic() {
    let mut names: Vec<String> = std::fs::read_dir(FIXTURES)
        .expect("fixtures directory")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.is_dir())
        .filter_map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .filter(|name| name.starts_with("newapi-"))
        .collect();
    names.sort();

    assert!(
        names.len() >= 7,
        "the ticket asks for at least five scenarios, found {names:?}"
    );

    for name in names {
        let site = Site::load(&name);
        assert!(site.synthetic, "{name} does not declare synthetic = true");
        assert!(
            site.shape.contains("not a live capture"),
            "{name} does not say its shape is inferred: {}",
            site.shape
        );
    }
}
