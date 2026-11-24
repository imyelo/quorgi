//! The three tools against the use cases: the same document the CLI prints, the same
//! failures, with no protocol in the way.
//!
//! Every test builds a temporary `QUORGI_HOME` and hands [`AppTools`] its own `open` and
//! `client` closures, so nothing reaches a real config or a real socket. The stub client
//! counts what it was asked: whether a tool refreshed, reused the stored snapshot or
//! never spoke to a provider is only observable as a request that did or did not arrive.
//!
//! The documents are compared as values, with `age_secs` set aside: that field is
//! computed from the instant the envelope is built, and two envelopes built a second
//! apart differ in it alone.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use quorgi::{App, Paths};
use quorgi_mcp::tools::{INSTRUCTIONS, TOOLS, input_schema};
use quorgi_mcp::{AppTools, Backend};
use quorgi_providers::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
use tempfile::TempDir;

/// The answer DeepSeek's balance endpoint gives, in the shape the adapter reads.
const BALANCE: &str = r#"{"is_available":true,"balance_infos":[
    {"currency":"CNY","total_balance":"110.00","granted_balance":"10.00","topped_up_balance":"100.00"}
]}"#;

/// The provider's 401 envelope, in the shape its recorded failures carry.
const UNAUTHENTICATED: &str =
    r#"{"error":{"message":"provider rejected the access token","type":"authentication_error"}}"#;

/// What a test's stub client answers, and how often it was asked.
#[derive(Clone)]
struct Stub {
    status: u16,
    body: String,
    hits: Arc<AtomicUsize>,
}

impl Stub {
    fn new(status: u16, body: &str, hits: Arc<AtomicUsize>) -> Self {
        Self {
            status,
            body: body.to_string(),
            hits,
        }
    }

    /// The count a test shares with its `client` closure.
    fn counter() -> Arc<AtomicUsize> {
        Arc::new(AtomicUsize::new(0))
    }
}

impl HttpClient for Stub {
    fn execute(&self, _request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        self.hits.fetch_add(1, Ordering::SeqCst);
        Ok(HttpResponse::new(self.status, self.body.clone()))
    }
}

/// A client that must never be asked: a tool that says it reads only the config has to
/// keep that promise.
struct NeverAsked;

impl HttpClient for NeverAsked {
    fn execute(&self, _request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        panic!("this tool must not ask a provider");
    }
}

/// A temporary root, as the CLI would see it through `QUORGI_HOME`.
struct Home {
    directory: TempDir,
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

    /// One enabled account and one disabled one: the list tool shows both.
    fn with_disabled_account() -> Self {
        let directory = tempfile::tempdir().expect("temp dir");
        let home = directory.path();

        fs::write(
            home.join("config.toml"),
            "[[accounts]]\nid = \"deepseek-main\"\nprovider = \"deepseek\"\n\
             credential = { kind = \"secret\", name = \"deepseek-main\" }\n\
             [[accounts]]\nid = \"codex-work\"\nprovider = \"codex\"\n\
             enabled = false\ncredential = { kind = \"file\", name = \"/tmp/auth.json\" }\n",
        )
        .expect("write config");
        fs::write(
            home.join("secrets.toml"),
            "deepseek-main = \"sk-test-key\"\n",
        )
        .expect("write secret store");

        Self { directory }
    }

    /// A root with no config at all: a fresh install.
    fn empty() -> Self {
        Self {
            directory: tempfile::tempdir().expect("temp dir"),
        }
    }

    /// A root whose config does not parse.
    fn broken() -> Self {
        let directory = tempfile::tempdir().expect("temp dir");
        fs::write(
            directory.path().join("config.toml"),
            "not = toml = at all\n",
        )
        .expect("write broken config");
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

/// [`AppTools`] over `home`, answering from `stub` and appending diagnostics to `log`.
fn tools_for(home: &Home, stub: Stub, log: Arc<Mutex<Vec<String>>>) -> AppTools<'static> {
    let paths = home.paths();

    AppTools::new(
        move || App::from_paths(&paths),
        move || Ok(Box::new(stub.clone()) as Box<dyn HttpClient>),
        true,
        move |line| {
            log.lock().expect("log lock").push(line.to_string());
        },
    )
}

/// [`AppTools`] over `home` with a client no tool is allowed to touch.
fn tools_without_a_provider(home: &Home) -> AppTools<'static> {
    let paths = home.paths();

    AppTools::new(
        move || App::from_paths(&paths),
        || Ok(Box::new(NeverAsked) as Box<dyn HttpClient>),
        false,
        |_| {},
    )
}

/// [`AppTools`] over a root that does not open, for the startup paths.
fn tools_that_cannot_open(home: &Home) -> AppTools<'static> {
    let paths = home.paths();

    AppTools::new(
        move || App::from_paths(&paths),
        || Ok(Box::new(NeverAsked) as Box<dyn HttpClient>),
        false,
        |_| {},
    )
}

/// The document as a value, with the one field that depends on the clock set aside.
fn without_age(text: &str) -> serde_json::Value {
    let mut value: serde_json::Value = serde_json::from_str(text).expect("a JSON document");
    if let Some(accounts) = value["accounts"].as_array_mut() {
        for account in accounts {
            account["age_secs"] = serde_json::Value::Null;
        }
    }
    value
}

fn new_log() -> Arc<Mutex<Vec<String>>> {
    Arc::new(Mutex::new(Vec::new()))
}

fn startup_error(result: Result<String, quorgi_mcp::ToolError>) -> String {
    let error = result.expect_err("a broken config is a tool error");
    assert!(error.data.is_none(), "no document exists to go with it");
    error.message
}

#[test]
fn the_tool_table_names_three_tools_and_schemas_only_when_there_is_an_argument() {
    let names: Vec<&str> = TOOLS.iter().map(|tool| tool.name).collect();
    assert_eq!(names, ["list_accounts", "get_usage", "refresh_usage"]);
    assert!(
        !INSTRUCTIONS.is_empty(),
        "a model gets one paragraph before it calls anything"
    );

    let list = input_schema(&TOOLS[0]);
    assert_eq!(list["type"], "object");
    assert_eq!(list["additionalProperties"], false);
    assert_eq!(list["properties"].as_object().map(|map| map.len()), Some(0));

    let get = input_schema(&TOOLS[1]);
    assert_eq!(get["properties"]["account"]["type"], "string");
    let description = get["properties"]["account"]["description"]
        .as_str()
        .expect("the argument explains itself");
    assert!(description.contains("list_accounts"), "{description}");
    assert_eq!(get["additionalProperties"], false);
}

#[test]
fn list_accounts_is_the_account_list_including_disabled_accounts_without_a_request() {
    let home = Home::with_disabled_account();
    let tools = tools_without_a_provider(&home);

    let text = tools.list_accounts().expect("the list is a read");

    assert_eq!(text, quorgi::render_list_json(&home.app().account_views()));
    let value: serde_json::Value = serde_json::from_str(&text).expect("a JSON document");
    assert_eq!(value["schema_version"], 1);
    assert_eq!(value["accounts"][0]["id"], "deepseek-main");
    assert_eq!(value["accounts"][1]["id"], "codex-work");
    assert_eq!(
        value["accounts"][1]["enabled"], false,
        "a disabled account is still configured"
    );
}

#[test]
fn get_usage_refreshes_once_and_then_reads_the_stored_snapshot() {
    let home = Home::with_deepseek_account();
    let hits = Stub::counter();
    let log = new_log();
    let tools = tools_for(&home, Stub::new(200, BALANCE, Arc::clone(&hits)), log);

    let text = tools.get_usage(None).expect("one implicit refresh runs");

    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "the stub stood in for the provider"
    );
    let value: serde_json::Value = serde_json::from_str(&text).expect("a JSON document");
    assert_eq!(value["schema_version"], 4);
    assert_eq!(value["accounts"][0]["account"], "deepseek-main");
    assert_eq!(value["accounts"][0]["status"], "ok");
    assert!(
        !value["accounts"][0]["balances"]
            .as_array()
            .expect("a balance list")
            .is_empty()
    );

    // The document is the one every surface builds from the same reports.
    let app = home.app();
    let accounts = app.accounts(None).expect("the one account is configured");
    let (reports, _) = app
        .query(
            &accounts,
            None,
            quorgi::Trigger::Implicit,
            false,
            &mut |_, _| {},
        )
        .expect("a cached read answers");
    assert_eq!(
        without_age(&text),
        without_age(&quorgi::envelope_json(&reports))
    );

    // The same process, moments later: the minimum interval and the shared state file
    // apply here too, so the provider is not asked again.
    let again = tools.get_usage(None).expect("the stored snapshot answers");
    assert_eq!(hits.load(Ordering::SeqCst), 1, "no second request");

    let one = tools
        .get_usage(Some("deepseek-main"))
        .expect("a named account answers");
    let one_text = one.clone();
    let one: serde_json::Value = serde_json::from_str(&one).expect("a JSON document");
    assert_eq!(one["accounts"].as_array().map(Vec::len), Some(1));
    assert_eq!(without_age(&one_text), without_age(&again));
}

#[test]
fn an_unknown_account_names_the_configured_ones_and_asks_nobody() {
    let home = Home::with_deepseek_account();
    let hits = Stub::counter();
    let tools = tools_for(&home, Stub::new(200, BALANCE, Arc::clone(&hits)), new_log());

    let error = tools
        .get_usage(Some("codex"))
        .expect_err("no such account is a tool error");

    assert_eq!(
        error.message,
        "unknown account \"codex\"; configured accounts: deepseek-main"
    );
    assert!(error.data.is_none());
    assert_eq!(hits.load(Ordering::SeqCst), 0, "the client was never built");
}

#[test]
fn refresh_usage_answers_with_a_document_and_fails_with_one_when_the_provider_refuses() {
    let home = Home::with_deepseek_account();
    let hits = Stub::counter();
    let tools = tools_for(&home, Stub::new(200, BALANCE, Arc::clone(&hits)), new_log());
    let text = tools.refresh_usage(None).expect("the provider answered");
    let value: serde_json::Value = serde_json::from_str(&text).expect("a JSON document");
    assert_eq!(value["accounts"][0]["status"], "ok");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // A 401 is a snapshot too: the numbers of the last observation and the reason the
    // new one failed, which is what the CLI's exit 1 reports.
    let home = Home::with_deepseek_account();
    let hits = Stub::counter();
    let tools = tools_for(
        &home,
        Stub::new(401, UNAUTHENTICATED, Arc::clone(&hits)),
        new_log(),
    );

    let error = tools
        .refresh_usage(None)
        .expect_err("a refused refresh is a tool error");
    let data = error.data.expect("the document comes with the error");
    let value: serde_json::Value = serde_json::from_str(&data).expect("a JSON document");
    assert_eq!(value["accounts"][0]["status"], "unauthenticated");
    assert!(
        error.message.contains("deepseek-main") && error.message.contains("unauthenticated"),
        "the reason names the account and its status: {}",
        error.message
    );
    assert!(
        error.message.contains("provider rejected the access token"),
        "the provider's own words are kept: {}",
        error.message
    );
}

#[test]
fn an_unreadable_configuration_is_a_tool_error_from_every_tool() {
    let home = Home::broken();
    let tools = tools_that_cannot_open(&home);

    for message in [
        startup_error(tools.list_accounts()),
        startup_error(tools.get_usage(None)),
        startup_error(tools.refresh_usage(None)),
    ] {
        assert!(message.contains("invalid config"), "{message}");
        assert!(
            message.contains("hint: run quorgi doctor"),
            "the command that fixes it travels with the reason: {message}"
        );
    }
}

#[test]
fn a_missing_configuration_is_an_empty_list_and_an_empty_envelope() {
    let home = Home::empty();
    let tools = tools_without_a_provider(&home);

    assert_eq!(
        tools.list_accounts().expect("nothing configured is a read"),
        "{\"schema_version\":1,\"accounts\":[]}"
    );
    assert_eq!(
        tools.get_usage(None).expect("nothing to ask"),
        "{\"schema_version\":4,\"accounts\":[]}"
    );
}

#[test]
fn diagnostics_reach_the_log_and_not_the_document() {
    let home = Home::with_deepseek_account();
    let hits = Stub::counter();
    let log = new_log();
    let tools = tools_for(
        &home,
        Stub::new(200, BALANCE, Arc::clone(&hits)),
        Arc::clone(&log),
    );

    let text = tools.get_usage(None).expect("one refresh runs");

    let lines = log.lock().expect("log lock").clone();
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("diag: deepseek-main:")),
        "the verbose diagnostics go to the log: {lines:?}"
    );
    let value: serde_json::Value = serde_json::from_str(&text).expect("a JSON document");
    assert_eq!(
        value["accounts"][0]["status"], "ok",
        "and the document is the only thing the tool returns"
    );

    // A quiet run still logs what `query` hands over; it just generates none of the
    // `--verbose` lines. Nothing here ever writes to stdout: the returned String is the
    // whole of the tool's output.
    let paths = home.paths();
    let quiet = AppTools::new(
        move || App::from_paths(&paths),
        move || Ok(Box::new(Stub::new(200, BALANCE, Stub::counter())) as Box<dyn HttpClient>),
        false,
        |_| {},
    );
    quiet.get_usage(None).expect("the stored snapshot answers");
}
