//! Fixture replay for adapter tests.
//!
//! A scenario directory holds a synthetic `usage.json`, an `auth.json` with fixed
//! placeholders, and a `meta.toml` that records the HTTP status. Nothing here
//! touches a real credential or a real provider.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use quorgi_core::domain::{Account, AccountId, CredentialKind, CredentialRef, ProviderId};
use quorgi_providers::http::{HttpClient, HttpError, HttpRequest, HttpResponse};
use toml_edit::Table;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");

pub struct Scenario {
    pub status: u16,
    pub body: Vec<u8>,
    pub auth_path: PathBuf,
}

impl Scenario {
    pub fn load(name: &str) -> Self {
        let dir = Path::new(FIXTURES).join(name);
        let body = std::fs::read(dir.join("usage.json"))
            .unwrap_or_else(|error| panic!("reading {name}/usage.json: {error}"));
        let meta = std::fs::read_to_string(dir.join("meta.toml"))
            .unwrap_or_else(|error| panic!("reading {name}/meta.toml: {error}"));
        let status = meta
            .lines()
            .find_map(|line| line.strip_prefix("http_status = "))
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(200);

        Self {
            status,
            body,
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

    pub fn replay(&self) -> Replay {
        Replay::new(vec![Ok(HttpResponse::new(self.status, self.body.clone()))])
    }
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
