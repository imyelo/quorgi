//! `quorgi` — a local-first observer for AI subscription quotas.
//!
//! This slice does one thing end to end: read `config.toml`, turn it into account
//! snapshots, and print them. No network request is made and no snapshot is stored,
//! so every account is `unavailable` — which is information, not a failure.

use std::process::ExitCode;

use quorgi_core::config::{self, Config};
use quorgi_core::credential;
use quorgi_core::domain::{Account, Snapshot};
use quorgi_core::envelope;
use quorgi_core::paths::Paths;
use quorgi_providers::PROVIDER_IDS;

const USAGE: &str = "usage: quorgi get [<account>] [--cached-only] [--json]";

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let Some(command) = arguments.next() else {
        return usage_error("missing command");
    };

    match command.as_str() {
        "get" => get(arguments),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => usage_error(&format!("unknown command \"{other}\"")),
    }
}

fn get(arguments: impl Iterator<Item = String>) -> ExitCode {
    let mut requested_account: Option<String> = None;
    let mut json = false;

    for argument in arguments {
        match argument.as_str() {
            "--json" => json = true,
            // Accepted for contract compatibility. Nothing can be refreshed yet, so
            // reading only the cache and reading the cache are the same thing.
            "--cached-only" => {}
            flag if flag.starts_with('-') => {
                return usage_error(&format!("unknown option \"{flag}\""));
            }
            account => {
                if requested_account.replace(account.to_string()).is_some() {
                    return usage_error("expected at most one account");
                }
            }
        }
    }

    let paths = Paths::from_env();
    if let Err(error) = paths.ensure_layout() {
        return fail(&format!("cannot prepare the data directory: {error}"));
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
        Err(error) => return fail(&error.to_string()),
    };

    let selected = match requested_account {
        Some(id) => match config
            .accounts
            .iter()
            .find(|account| account.id.as_str() == id)
        {
            Some(account) => vec![account],
            None => return unknown_account(&config, &id),
        },
        None => config
            .accounts
            .iter()
            .filter(|account| account.enabled)
            .collect(),
    };

    let snapshots: Vec<Snapshot> = selected.into_iter().map(snapshot_for).collect();

    if json {
        println!("{}", envelope::render_json(&snapshots));
    } else {
        print!("{}", envelope::render_text(&snapshots));
    }

    ExitCode::SUCCESS
}

/// The snapshot of an account that has not been refreshed.
///
/// A credential that cannot be read is reported on the account, not as a process
/// failure: one broken account must not hide the others.
fn snapshot_for(account: &Account) -> Snapshot {
    match credential::unreadable(&account.credential) {
        Some(error) => Snapshot::misconfigured(account, error),
        None => Snapshot::unrefreshed(account),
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
