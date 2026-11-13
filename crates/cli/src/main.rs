//! `quorgi` — a local-first observer for AI subscription quotas.
//!
//! `refresh` fetches one account (or all enabled accounts), normalises the answer
//! and writes a snapshot. `get` refreshes by default and reads the same snapshots,
//! while `get --cached-only` never opens a socket.
//!
//! Both commands go through the coordinator, which owns the per-account lock, the
//! minimum interval and the failure backoff. One command invocation is a sequence of
//! independent per-account decisions: one account's lock or backoff never delays
//! another's output.

use std::collections::HashMap;
use std::process::ExitCode;

use jiff::Timestamp;

use quorgi_core::clock::SystemClock;
use quorgi_core::config::{self, Config};
use quorgi_core::coordinator::{Coordinator, Limits, Outcome, Trigger};
use quorgi_core::domain::{Account, ErrorInfo, Snapshot, Status};
use quorgi_core::envelope;
use quorgi_core::paths::Paths;
use quorgi_core::redact::redact;
use quorgi_core::state::StateStore;
use quorgi_core::store::SnapshotStore;
use quorgi_providers::http::ReqwestClient;
use quorgi_providers::{PROVIDER_IDS, codex};

const USAGE: &str = "usage: quorgi get [<account>] [--cached-only] [--verbose] [--json]\n       quorgi refresh [<account>] [--verbose] [--json]";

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
    verbose: bool,
}

fn parse(
    arguments: impl Iterator<Item = String>,
    allow_cached_only: bool,
) -> Result<Parsed, ExitCode> {
    let mut parsed = Parsed::default();

    for argument in arguments {
        match argument.as_str() {
            "--json" => parsed.json = true,
            "--verbose" => parsed.verbose = true,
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

/// Everything the coordination layer needs, resolved from one config read.
struct Environment {
    config: Config,
    store: SnapshotStore,
    state: StateStore,
    locks: std::path::PathBuf,
}

fn get(arguments: impl Iterator<Item = String>) -> ExitCode {
    let parsed = match parse(arguments, true) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let environment = match environment() {
        Ok(environment) => environment,
        Err(code) => return code,
    };
    let (config, store) = (&environment.config, &environment.store);

    let accounts = match selected(config, parsed.account.as_deref()) {
        Ok(accounts) => accounts,
        Err(code) => return code,
    };

    // A cached read never takes a lock, never requests, and never writes state.
    let client = if parsed.cached_only {
        None
    } else {
        match ReqwestClient::new() {
            Ok(client) => Some(client),
            Err(error) => return fail(&format!("cannot prepare the HTTP client: {error}")),
        }
    };

    let clock = SystemClock;
    let coordinator = Coordinator::new(
        &environment.store,
        &environment.state,
        &environment.locks,
        &clock,
    );
    let mut ttls: HashMap<String, u64> = HashMap::new();
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut snapshots = Vec::with_capacity(accounts.len());

    for account in accounts {
        let Some(limits) = limits(config, account) else {
            return fail(&no_adapter(account));
        };
        ttls.insert(account.id.as_str().to_string(), limits.ttl_secs);
        labels.insert(account.id.as_str().to_string(), account.label.clone());

        let mut note = None;
        let snapshot = match client.as_ref() {
            None => store
                .load(&account.id)
                .unwrap_or_else(|| Snapshot::unrefreshed(account)),
            Some(client) => {
                let outcome =
                    coordinator.run(account, Trigger::Implicit, limits, |previous, now| {
                        codex::fetch(account, previous, client, now)
                    });
                note = outcome.as_ref().ok().map(describe_outcome);

                match outcome {
                    Ok(Outcome::Reused(snapshot) | Outcome::Refreshed(snapshot)) => snapshot,
                    Ok(Outcome::TimedOut(previous)) => busy(account, previous),
                    Err(error) => {
                        return fail(&format!("cannot refresh {}: {error}", account.id));
                    }
                }
            }
        };

        diagnostics(parsed.verbose, account, note, &snapshot);
        snapshots.push(snapshot);
    }

    print(&snapshots, parsed.json, &ttls, &labels);
    ExitCode::SUCCESS
}

fn refresh(arguments: impl Iterator<Item = String>) -> ExitCode {
    let parsed = match parse(arguments, false) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let environment = match environment() {
        Ok(environment) => environment,
        Err(code) => return code,
    };
    let config = &environment.config;

    let accounts = match selected(config, parsed.account.as_deref()) {
        Ok(accounts) => accounts,
        Err(code) => return code,
    };

    let client = match ReqwestClient::new() {
        Ok(client) => client,
        Err(error) => return fail(&format!("cannot prepare the HTTP client: {error}")),
    };

    let clock = SystemClock;
    let coordinator = Coordinator::new(
        &environment.store,
        &environment.state,
        &environment.locks,
        &clock,
    );
    let mut ttls: HashMap<String, u64> = HashMap::new();
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut snapshots = Vec::with_capacity(accounts.len());
    let mut failed = false;

    for account in accounts {
        let Some(limits) = limits(config, account) else {
            return fail(&no_adapter(account));
        };
        ttls.insert(account.id.as_str().to_string(), limits.ttl_secs);
        labels.insert(account.id.as_str().to_string(), account.label.clone());

        let outcome = coordinator.run(account, Trigger::Explicit, limits, |previous, now| {
            codex::fetch(account, previous, &client, now)
        });
        let note = outcome.as_ref().ok().map(describe_outcome);

        let snapshot = match outcome {
            // Reused is a legitimate outcome: the minimum interval has not elapsed,
            // or another process just refreshed the same account.
            Ok(Outcome::Reused(snapshot) | Outcome::Refreshed(snapshot)) => snapshot,
            Ok(Outcome::TimedOut(previous)) => {
                eprintln!(
                    "error: timed out waiting for another quorgi refresh of {}; nothing written",
                    account.id
                );
                failed = true;
                previous.unwrap_or_else(|| Snapshot::unrefreshed(account))
            }
            Err(error) => return fail(&format!("cannot refresh {}: {error}", account.id)),
        };

        diagnostics(parsed.verbose, account, note, &snapshot);
        if snapshot.status != Status::Ok {
            failed = true;
        }
        snapshots.push(snapshot);
    }

    print(&snapshots, parsed.json, &ttls, &labels);

    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// Reads config and prepares the stores. Only hard errors reach the caller.
fn environment() -> Result<Environment, ExitCode> {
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

    Ok(Environment {
        config,
        store: SnapshotStore::new(paths.snapshots_dir()),
        state: StateStore::new(paths.state_file()),
        locks: paths.locks_dir(),
    })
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

/// The TTL and interval in force for one account.
fn limits(config: &Config, account: &Account) -> Option<Limits> {
    quorgi_providers::limits(
        account.provider.as_str(),
        config.providers.get(account.provider.as_str()),
    )
}

fn no_adapter(account: &Account) -> String {
    format!(
        "no adapter for provider \"{}\" (account {})",
        account.provider, account.id
    )
}

/// The snapshot to show when the refresh lock could not be taken in time.
///
/// This is an output-only status: the stored snapshot keeps its own values, so the
/// next command still sees the last real observation.
fn busy(account: &Account, previous: Option<Snapshot>) -> Snapshot {
    let mut snapshot = previous.unwrap_or_else(|| Snapshot::unrefreshed(account));
    snapshot.status = Status::Unavailable;
    snapshot.error = Some(ErrorInfo::new(
        "another quorgi refresh is still running; showing the last snapshot",
    ));
    snapshot
}

/// One phrase for what the coordinator did, as `--verbose` reports it.
fn describe_outcome(outcome: &Outcome) -> &'static str {
    match outcome {
        Outcome::Reused(_) => "no request; using the stored snapshot",
        Outcome::Refreshed(_) => "refresh ran",
        Outcome::TimedOut(_) => "timed out waiting for another refresh",
    }
}

/// Redacted diagnostics, only when asked for. Nothing here is a separate path around
/// the redactor: an error message printed here goes through the same rewrite as the
/// one in the JSON envelope.
fn diagnostics(verbose: bool, account: &Account, note: Option<&str>, snapshot: &Snapshot) {
    if !verbose {
        return;
    }

    if let Some(note) = note {
        eprintln!("diag: {}: {note}", account.id);
    }
    eprintln!("diag: {}: status {}", account.id, snapshot.status.as_str());
    if let Some(error) = &snapshot.error {
        eprintln!("diag: {}: {}", account.id, redact(&error.message));
    }
}

fn print(
    snapshots: &[Snapshot],
    json: bool,
    ttls: &HashMap<String, u64>,
    labels: &HashMap<String, String>,
) {
    let now = Timestamp::now();
    if json {
        println!(
            "{}",
            envelope::render_json_at_with(snapshots, now, |snapshot| {
                ttls.get(snapshot.account.as_str()).copied()
            })
        );
    } else {
        print!(
            "{}",
            envelope::render_text_at_with(
                snapshots,
                now,
                |snapshot| ttls.get(snapshot.account.as_str()).copied(),
                |snapshot| labels.get(snapshot.account.as_str()).cloned(),
            )
        );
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
    eprintln!("error: {}", redact(message));
    ExitCode::from(2)
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("error: {message}\n{USAGE}");
    ExitCode::from(2)
}
