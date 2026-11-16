//! `quorgi auth`: the one command that obtains a credential instead of reading one.
//!
//! Only `qianwen` is managed this way today. The command runs the platform's PKCE
//! device flow, prints the verification URL, waits for approval and writes the token
//! to quorgi's managed credential file. It never prints the token and never runs as
//! part of `get`, `refresh` or the tab bar: those only read what this command wrote.
//!
//! An account that reads the qianwen CLI's keychain needs no login here; the CLI owns
//! that credential. An account with any other kind is not managed and is refused with
//! the kind it actually uses, so a typo cannot silently replace a working source.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use quorgi_core::config;
use quorgi_core::credential;
use quorgi_core::domain::{CredentialKind, Failure, Status};
use quorgi_core::paths::Paths;
use quorgi_providers::PROVIDER_IDS;
use quorgi_providers::http::ReqwestClient;
use quorgi_providers::qianwen;

const USAGE: &str = "usage: quorgi auth login <account> [--timeout <seconds>]";

/// How long to wait for approval when the flag is absent.
const DEFAULT_TIMEOUT_SECS: u64 = 300;

pub fn run(arguments: impl Iterator<Item = String>) -> ExitCode {
    let mut arguments = arguments;
    let Some(subcommand) = arguments.next() else {
        return usage_error("missing auth subcommand");
    };

    match subcommand.as_str() {
        "login" => login(arguments),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => usage_error(&format!("unknown auth subcommand \"{other}\"")),
    }
}

fn login(arguments: impl Iterator<Item = String>) -> ExitCode {
    let mut arguments = arguments;
    let mut account_id = None;
    let mut timeout = DEFAULT_TIMEOUT_SECS;

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--timeout" => {
                let Some(value) = arguments.next() else {
                    return usage_error("--timeout needs a number of seconds");
                };
                let Ok(parsed) = value.parse::<u64>() else {
                    return usage_error(&format!("--timeout \"{value}\" is not a number"));
                };
                if parsed == 0 {
                    return usage_error("--timeout must be at least one second");
                }
                timeout = parsed;
            }
            flag if flag.starts_with('-') => {
                return usage_error(&format!("unknown option \"{flag}\""));
            }
            value => {
                if account_id.replace(value.to_string()).is_some() {
                    return usage_error("name one account");
                }
            }
        }
    }

    let Some(account_id) = account_id else {
        return usage_error("missing account id");
    };

    let paths = Paths::from_env();
    let config = match config::load(&paths.config_file(), PROVIDER_IDS) {
        Ok(Some(config)) => config,
        Ok(None) => {
            eprintln!(
                "auth: no config at {}; add an account first",
                paths.config_file().display()
            );
            return ExitCode::from(2);
        }
        Err(error) => {
            eprintln!("auth: {error}");
            return ExitCode::from(2);
        }
    };

    let Some(account) = config
        .accounts
        .iter()
        .find(|account| account.id.as_str() == account_id)
    else {
        eprintln!(
            "auth: no account \"{account_id}\" in {}",
            paths.config_file().display()
        );
        return ExitCode::from(2);
    };

    if account.provider.as_str() != qianwen::ID {
        eprintln!(
            "auth: account \"{account_id}\" is provider \"{}\"; only qianwen has a managed login",
            account.provider
        );
        return ExitCode::from(2);
    }

    match account.credential.kind {
        CredentialKind::Managed => {}
        CredentialKind::Keychain => {
            println!(
                "account \"{account_id}\" reads the qianwen CLI keychain; no quorgi login is needed"
            );
            return ExitCode::SUCCESS;
        }
        other => {
            eprintln!(
                "auth: account \"{account_id}\" uses credential kind \"{}\"; change it to \"managed\" to use this login",
                kind_name(other)
            );
            return ExitCode::from(2);
        }
    }

    let Some(name) = account.credential.name.clone() else {
        eprintln!("auth: managed credential has no name; fix the account first");
        return ExitCode::from(2);
    };

    let client = match ReqwestClient::new() {
        Ok(client) => client,
        Err(error) => {
            eprintln!("auth: cannot prepare the HTTP client: {error}");
            return ExitCode::from(2);
        }
    };

    // Tests point the flow at a loopback stub; a person never needs this variable.
    let auth_base = std::env::var("QUORGI_QIANWEN_AUTH_URL")
        .ok()
        .filter(|base| !base.trim().is_empty())
        .unwrap_or_else(|| qianwen::auth::DEFAULT_AUTH_BASE_URL.to_string());
    let mut session = match qianwen::auth::start(&client, &auth_base) {
        Ok(session) => session,
        Err(failure) => return fail(&failure),
    };

    println!("open this URL to authorize quorgi:");
    println!("  {}", session.verification_url());
    println!("waiting for approval (Ctrl-C to abort)...");

    let deadline =
        Instant::now() + Duration::from_secs(timeout.min(session.expires_in().as_secs().max(1)));
    loop {
        if Instant::now() >= deadline {
            eprintln!("auth: timed out waiting for approval; run the login again");
            return ExitCode::from(1);
        }

        std::thread::sleep(session.interval());

        match session.poll(&client) {
            Ok(qianwen::auth::Poll::Pending) => continue,
            Ok(qianwen::auth::Poll::Complete(credentials)) => {
                let path = match credential::write_managed(
                    &paths.secrets_file(),
                    &name,
                    &credentials.access_token,
                    credentials.expires_at,
                    credentials.user_label.as_deref(),
                ) {
                    Ok(path) => path,
                    Err(failure) => return fail(&failure),
                };

                if let Some(label) = credentials.user_label {
                    println!("authorized as {label}");
                } else {
                    println!("authorized");
                }
                if let Some(expires_at) = credentials.expires_at {
                    println!("token expires at {expires_at}");
                } else {
                    println!("the provider stated no expiry");
                }
                println!("credential: {}", path.display());
                return ExitCode::SUCCESS;
            }
            Err(failure) => return fail(&failure),
        }
    }
}

fn fail(failure: &Failure) -> ExitCode {
    eprintln!("auth: {}", failure.message);
    match failure.status {
        Status::Misconfigured => ExitCode::from(2),
        _ => ExitCode::from(1),
    }
}

fn kind_name(kind: CredentialKind) -> &'static str {
    match kind {
        CredentialKind::Env => "env",
        CredentialKind::Secret => "secret",
        CredentialKind::File => "file",
        CredentialKind::Keychain => "keychain",
        CredentialKind::Managed => "managed",
        CredentialKind::None => "none",
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("auth: {message}");
    eprintln!("{USAGE}");
    ExitCode::from(2)
}
