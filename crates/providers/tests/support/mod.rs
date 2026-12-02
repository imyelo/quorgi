//! Fixture replay for adapter tests.
//!
//! A scenario directory holds a synthetic `usage.json`, an optional `reset-cards.json`
//! for the detail endpoint, an optional `balance.json` for the account report, an
//! `auth.json` with fixed placeholders, and a `meta.toml` that records the HTTP status
//! of each. Nothing here touches a real credential or a real provider.
//!
//! A scenario without a detail file queues no response for it: the adapter's next call
//! then fails, which is the absent-detail degradation, not a fixture error. The account
//! report comes third, so its body is queued only behind a reset answer.

use quorgi_core::domain::{Account, AccountId, CredentialKind, CredentialRef, ProviderId};
use quorgi_providers::command::{self, Invocation, Output, Runner};
use quorgi_providers::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use toml_edit::Table;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

/// The path of one file inside a scenario directory.
pub fn fixture(name: &str, file: &str) -> PathBuf {
    Path::new(FIXTURES).join(name).join(file)
}

pub struct Scenario {
    pub status: u16,
    pub body: Vec<u8>,
    pub reset_cards_status: u16,
    pub reset_cards_body: Option<Vec<u8>>,
    pub balance_status: u16,
    pub balance_body: Option<Vec<u8>>,
    pub auth_path: PathBuf,
}

impl Scenario {
    pub fn load(name: &str) -> Self {
        let dir = Path::new(FIXTURES).join(name);
        let body = std::fs::read(dir.join("usage.json"))
            .unwrap_or_else(|error| panic!("reading {name}/usage.json: {error}"));
        let meta = std::fs::read_to_string(dir.join("meta.toml"))
            .unwrap_or_else(|error| panic!("reading {name}/meta.toml: {error}"));
        let status = meta_value(&meta, "http_status")
            .and_then(|value| value.parse().ok())
            .unwrap_or(200);
        let reset_cards_status = meta_value(&meta, "reset_cards_status")
            .and_then(|value| value.parse().ok())
            .unwrap_or(200);
        let balance_status = meta_value(&meta, "balance_status")
            .and_then(|value| value.parse().ok())
            .unwrap_or(200);
        let reset_cards_body = std::fs::read(dir.join("reset-cards.json")).ok();
        let balance_body = std::fs::read(dir.join("balance.json")).ok();

        Self {
            status,
            body,
            reset_cards_status,
            reset_cards_body,
            balance_status,
            balance_body,
            auth_path: dir.join("auth.json"),
        }
    }

    pub fn account(&self) -> Account {
        Account {
            id: AccountId::new("codex-work"),
            provider: ProviderId::new("codex"),
            label: "codex-work".to_string(),
            credential: CredentialRef {
                kind: CredentialKind::File,
                name: Some(self.auth_path.display().to_string()),
            },
            options: Table::new(),
            enabled: true,
        }
    }

    pub fn account_with_base(&self, base: &str) -> Account {
        let mut account = self.account();
        account
            .options
            .insert("base_url", toml_edit::value(base.to_string()));
        account
    }

    /// The queued answers of one refresh: usage, then the detail responses the scenario
    /// has. The account report comes after the reset list, so it is queued only behind
    /// one.
    pub fn replay(&self) -> Replay {
        let mut responses = vec![Ok(HttpResponse::new(self.status, self.body.clone()))];
        if let Some(body) = &self.reset_cards_body {
            responses.push(Ok(HttpResponse::new(self.reset_cards_status, body.clone())));
            if let Some(balance) = &self.balance_body {
                responses.push(Ok(HttpResponse::new(self.balance_status, balance.clone())));
            }
        }
        Replay::new(responses)
    }
}

fn meta_value<'a>(meta: &'a str, key: &str) -> Option<&'a str> {
    meta.lines().find_map(|line| {
        line.strip_prefix(key)
            .and_then(|rest| rest.strip_prefix(" = "))
            .map(str::trim)
    })
}

pub struct Replay {
    responses: Mutex<VecDeque<Result<HttpResponse, HttpError>>>,
    requests: Mutex<Vec<HttpRequest>>,
}

impl Replay {
    pub fn new(responses: Vec<Result<HttpResponse, HttpError>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn failing(error: HttpError) -> Self {
        Self::new(vec![Err(error)])
    }

    pub fn requests(&self) -> Vec<HttpRequest> {
        self.requests.lock().expect("requests lock").clone()
    }
}

impl HttpClient for Replay {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.clone());

        self.responses
            .lock()
            .expect("responses lock")
            .pop_front()
            .unwrap_or_else(|| Err(HttpError::Transport("no response queued".to_string())))
    }
}

/// A scripted child-process runner: one queued answer per run.
///
/// The adapter under test builds the invocation it would really run, so a case can
/// assert the program, its arguments and its deadline as well as the answer. Nothing
/// here starts a process.
pub struct Stub {
    outputs: Mutex<VecDeque<Result<Output, command::CommandError>>>,
    invocations: Mutex<Vec<Invocation>>,
}

impl Stub {
    pub fn new(outputs: Vec<Result<Output, command::CommandError>>) -> Self {
        Self {
            outputs: Mutex::new(outputs.into()),
            invocations: Mutex::new(Vec::new()),
        }
    }

    /// One successful run that printed `stdout`.
    pub fn printing(stdout: impl Into<Vec<u8>>) -> Self {
        Self::new(vec![Ok(Output {
            status: Some(0),
            stdout: stdout.into(),
            stderr: Vec::new(),
        })])
    }

    /// One run that never produced an answer.
    pub fn failing(error: command::CommandError) -> Self {
        Self::new(vec![Err(error)])
    }

    pub fn invocations(&self) -> Vec<Invocation> {
        self.invocations.lock().expect("invocations lock").clone()
    }
}

impl Runner for Stub {
    fn run(&self, invocation: &Invocation) -> Result<Output, command::CommandError> {
        self.invocations
            .lock()
            .expect("invocations lock")
            .push(invocation.clone());

        self.outputs
            .lock()
            .expect("outputs lock")
            .pop_front()
            .unwrap_or_else(|| {
                Err(command::CommandError::Failed(
                    "no output queued".to_string(),
                ))
            })
    }
}
