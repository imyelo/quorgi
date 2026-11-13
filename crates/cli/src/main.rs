//! `quorgi` — a local-first observer for AI subscription quotas.
//!
//! `refresh` fetches one account (or all enabled accounts), normalises the answer
//! and writes a snapshot. `get` refreshes by default and reads the same snapshots,
//! while `get --cached-only` never opens a socket.

use std::process::ExitCode;

use jiff::Timestamp;

use quorgi_core::config::{self, Config};
use quorgi_core::domain::{Account, Snapshot, Status};
use quorgi_core::envelope;
use quorgi_core::paths::Paths;
use quorgi_core::store::SnapshotStore;
use quorgi_providers::http::{HttpClient, ReqwestClient};
use quorgi_providers::{PROVIDER_IDS, codex};

const USAGE: &str = "usage: quorgi get [<account>] [--cached-only] [--json]\n       quorgi refresh [<account>] [--json]";

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let Some(command) = arguments.next() else {
        return usage_error("missing command");
    };

    match command.as_str() {
        "get" => get(arguments),
        "refresh" => refresh(arguments),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => usage_error(&format!("unknown command \"{other}\"")),
    }
}

#[derive(Debug, Default)]
struct Parsed {
    account: Option<String>,
    json: bool,
    cached_only: bool,
}

fn parse(
    arguments: impl Iterator<Item = String>,
    allow_cached_only: bool,
) -> Result<Parsed, ExitCode> {
    let mut parsed = Parsed::default();

    for argument in arguments {
        match argument.as_str() {
            "--json" => parsed.json = true,
            "--cached-only" if allow_cached_only => parsed.cached_only = true,
            flag if flag.starts_with('-') => {
                return Err(usage_error(&format!("unknown option \"{flag}\"")));
            }
            account => {
                if parsed.account.replace(account.to_string()).is_some() {
                    return Err(usage_error("expected at most one account"));
                }
            }
        }
    }

    Ok(parsed)
}

fn get(arguments: impl Iterator<Item = String>) -> ExitCode {
    let parsed = match parse(arguments, true) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let (config, store) = match environment() {
        Ok(environment) => environment,
        Err(code) => return code,
    };

    let accounts = match selected(&config, parsed.account.as_deref()) {
        Ok(accounts) => accounts,
        Err(code) => return code,
    };

    let client = if parsed.cached_only {
        None
    } else {
        match ReqwestClient::new() {
            Ok(client) => Some(client),
            Err(error) => return fail(&format!("cannot prepare the HTTP client: {error}")),
        }
    };

    let now = Timestamp::now();
    let mut snapshots = Vec::with_capacity(accounts.len());
    for account in accounts {
        let previous = store
            .load(&account.id)
            .unwrap_or_else(|| Snapshot::unrefreshed(account));

        let snapshot = match client.as_ref() {
            Some(client) => match refresh_one(account, &previous, &store, client, now) {
                Ok(snapshot) => snapshot,
                Err(message) => return fail(&message),
            },
            None => previous,
        };

        snapshots.push(snapshot);
    }

    print(&snapshots, parsed.json);
    ExitCode::SUCCESS
}

fn refresh(arguments: impl Iterator<Item = String>) -> ExitCode {
    let parsed = match parse(arguments, false) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let (config, store) = match environment() {
        Ok(environment) => environment,
        Err(code) => return code,
    };

    let accounts = match selected(&config, parsed.account.as_deref()) {
        Ok(accounts) => accounts,
        Err(code) => return code,
    };

    let client = match ReqwestClient::new() {
        Ok(client) => client,
        Err(error) => return fail(&format!("cannot prepare the HTTP client: {error}")),
    };

    let now = Timestamp::now();
    let mut snapshots = Vec::with_capacity(accounts.len());
    let mut failed = false;
    for account in accounts {
        let previous = store
            .load(&account.id)
            .unwrap_or_else(|| Snapshot::unrefreshed(account));

        let snapshot = match refresh_one(account, &previous, &store, &client, now) {
            Ok(snapshot) => snapshot,
            Err(message) => return fail(&message),
        };

        if snapshot.status != Status::Ok {
            failed = true;
        }
        snapshots.push(snapshot);
    }

    print(&snapshots, parsed.json);

    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Reads config and prepares the snapshot store. Only hard errors reach the caller.
fn environment() -> Result<(Config, SnapshotStore), ExitCode> {
    let paths = Paths::from_env();
    if let Err(error) = paths.ensure_layout() {
        return Err(fail(&format!("cannot prepare the data directory: {error}")));
    }

    let config = match config::load(&paths.config_file(), PROVIDER_IDS) {
        Ok(Some(config)) => config,
        Ok(None) => {
            eprintln!(
                "hint: no config file at {}; no accounts to show",
                paths.config_file().display()
            );
            Config::default()
        }
        Err(error) => return Err(fail(&error.to_string())),
    };

    Ok((config, SnapshotStore::new(paths.snapshots_dir())))
}

fn selected<'a>(config: &'a Config, requested: Option<&str>) -> Result<Vec<&'a Account>, ExitCode> {
    match requested {
        Some(id) => match config
            .accounts
            .iter()
            .find(|account| account.id.as_str() == id)
        {
            Some(account) => Ok(vec![account]),
            None => Err(unknown_account(config, id)),
        },
        None => Ok(config
            .accounts
            .iter()
            .filter(|account| account.enabled)
            .collect()),
    }
}

/// Fetches one account, merges the outcome with what was already known, and stores it.
///
/// One call is one refresh: the adapter may issue one or two requests inside it, and
/// intervals and locks belong around this call, not around individual requests.
///
/// A failed fetch keeps the previous values and the previous `observed_at`; only
/// the status and the error change. A snapshot is never rewritten with nulls.
fn refresh_one(
    account: &Account,
    previous: &Snapshot,
    store: &SnapshotStore,
    http: &dyn HttpClient,
    now: Timestamp,
) -> Result<Snapshot, String> {
    let snapshot = codex::fetch(account, previous, http, now);

    store
        .save(&snapshot)
        .map_err(|error| format!("cannot write snapshot for {}: {error}", account.id))?;

    Ok(snapshot)
}

fn print(snapshots: &[Snapshot], json: bool) {
    if json {
        println!("{}", envelope::render_json_at(snapshots, Timestamp::now()));
    } else {
        print!("{}", envelope::render_text(snapshots));
    }
}

fn unknown_account(config: &Config, id: &str) -> ExitCode {
    let known: Vec<&str> = config
        .accounts
        .iter()
        .map(|account| account.id.as_str())
        .collect();
    let list = if known.is_empty() {
        "none configured".to_string()
    } else {
        known.join(", ")
    };

    fail(&format!(
        "unknown account \"{id}\"; configured accounts: {list}"
    ))
}

fn fail(message: &str) -> ExitCode {
    eprintln!("error: {message}");
    ExitCode::from(2)
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("error: {message}\n{USAGE}");
    ExitCode::from(2)
}
