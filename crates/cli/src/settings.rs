//! JSON settings commands used by the desktop application.
//!
//! Reads expose editable configuration and credential references. Writes compare
//! the raw document revision under the same lock as `accounts add` and modify one
//! requested section. Credential values never enter the response.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use quorgi_core::config::{self, Config};
use quorgi_core::credential;
use quorgi_core::domain::{CredentialKind, CredentialRef};
use quorgi_core::paths::Paths;
use quorgi_core::redact::redact;
use quorgi_core::settings::{self, AccountInput, Operation, Request};
use quorgi_providers as providers;
use serde_json::{Value, json};

const USAGE: &str = "usage: quorgi settings read\n       quorgi settings apply\n       quorgi settings check-keychain <provider>";

pub fn run(arguments: impl Iterator<Item = String>) -> ExitCode {
    let mut arguments = arguments;
    let Some(command) = arguments.next() else {
        return fail(USAGE);
    };
    match command.as_str() {
        "read" if arguments.next().is_none() => read(),
        "apply" if arguments.next().is_none() => apply(),
        "check-keychain" => {
            let Some(provider) = arguments.next() else {
                return fail(USAGE);
            };
            if arguments.next().is_some() {
                return fail(USAGE);
            }
            check_keychain(&provider)
        }
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => fail(USAGE),
    }
}

fn read() -> ExitCode {
    let paths = Paths::from_env();
    match read_document(&paths) {
        Ok((text, config)) => {
            println!("{}", snapshot(text.as_deref(), &config));
            ExitCode::SUCCESS
        }
        Err(error) => fail(&error),
    }
}

fn apply() -> ExitCode {
    let request: Request = match serde_json::from_reader(io::stdin().lock()) {
        Ok(request) => request,
        Err(error) => {
            return fail(&format!(
                "invalid settings request at line {} column {}",
                error.line(),
                error.column()
            ));
        }
    };
    let paths = Paths::from_env();
    let path = paths.config_file();
    let _lock = match config::ConfigLock::acquire(&path, Duration::from_secs(5)) {
        Ok(Some(lock)) => lock,
        Ok(None) => return fail("configuration is being changed by another process; retry"),
        Err(error) => return fail(&format!("cannot lock {}: {error}", path.display())),
    };
    let existing = match read_text(&paths) {
        Ok(text) => text,
        Err(error) => return fail(&error),
    };
    if settings::revision(existing.as_deref()) != request.revision {
        eprintln!("error: configuration changed since it was read; reload settings before saving");
        return ExitCode::from(3);
    }
    let current = match config::parse(
        existing.as_deref().unwrap_or_default(),
        &path,
        providers::PROVIDER_IDS,
    ) {
        Ok(config) => config,
        Err(error) => return fail(&error.to_string()),
    };
    if let Err(code) = validate(&request.operation, &current) {
        return code;
    }
    let updated = match settings::update(
        existing.as_deref().unwrap_or_default(),
        &path,
        &request.operation,
        providers::PROVIDER_IDS,
        providers::known_options,
    ) {
        Ok(updated) => updated,
        Err(error) => return fail(&error),
    };
    let config = match config::parse(&updated, &path, providers::PROVIDER_IDS) {
        Ok(config) => config,
        Err(error) => return fail(&error.to_string()),
    };
    let changed = existing.as_deref().unwrap_or_default() != updated;
    if changed && let Err(error) = config::write_atomic(&path, &updated) {
        return fail(&format!("cannot write {}: {error}", path.display()));
    }
    let final_text = if changed {
        Some(updated.as_str())
    } else {
        existing.as_deref()
    };
    println!("{}", snapshot(final_text, &config));
    ExitCode::SUCCESS
}

fn read_document(paths: &Paths) -> Result<(Option<String>, Config), String> {
    let text = read_text(paths)?;
    let config = config::parse(
        text.as_deref().unwrap_or_default(),
        &paths.config_file(),
        providers::PROVIDER_IDS,
    )
    .map_err(|error| error.to_string())?;
    Ok((text, config))
}

fn read_text(paths: &Paths) -> Result<Option<String>, String> {
    let path = paths.config_file();
    Ok(match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("cannot read {}: {error}", path.display())),
    })
}

fn snapshot(text: Option<&str>, config: &Config) -> Value {
    let display_names = settings::account_display_names(text.unwrap_or(""));
    let accounts: Vec<_> = config
        .accounts
        .iter()
        .map(|account| {
            let label = display_names
                .get(account.id.as_str())
                .map(String::as_str)
                .unwrap_or("");
            let view = quorgi_core::accounts::CredentialView::from_account(account);
            let mut reference = json!({"kind": view.kind});
            if let Some(name) = &account.credential.name {
                reference["name"] = json!(name);
            }
            let options: BTreeMap<_, _> = providers::known_options(account.provider.as_str())
                .iter()
                .filter_map(|key| {
                    let setting = account.options.get(key)?;
                    let value = setting
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| setting.as_integer().map(|number| number.to_string()))?;
                    Some((key.to_string(), value))
                })
                .collect();
            json!({
                "id": account.id.as_str(),
                "provider": account.provider.as_str(),
                "label": label,
                "enabled": account.enabled,
                "credential": reference,
                "options": options,
            })
        })
        .collect();
    let refresh: BTreeMap<_, _> = providers::PROVIDER_IDS
        .iter()
        .map(|provider| {
            let default = providers::limits(provider, None).expect("registered provider");
            let mut rule = json!({
                "default_min_interval_secs": default.min_interval_secs,
                "default_ttl_secs": default.ttl_secs,
            });
            if let Some(custom) = config.providers.get(*provider) {
                if let Some(value) = custom.min_interval_secs {
                    rule["min_interval_secs"] = json!(value);
                }
                if let Some(value) = custom.ttl_secs {
                    rule["ttl_secs"] = json!(value);
                }
            }
            (provider.to_string(), rule)
        })
        .collect();
    let mut display = json!({"rate": config.display.rate});
    if let Some(currency) = &config.display.currency {
        display["currency"] = json!(currency);
    }
    let public_ip = config
        .precondition
        .as_ref()
        .and_then(|precondition| precondition.public_ip.as_ref());
    let expected_addresses = public_ip
        .map(|condition| {
            condition
                .expect
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut protection = json!({
        "enabled": public_ip.is_some(),
        "expect": expected_addresses,
    });
    if let Some(endpoint) = public_ip.and_then(|condition| condition.endpoint.as_ref()) {
        protection["endpoint"] = json!(endpoint);
    }
    json!({
        "schema_version": 1,
        "revision": settings::revision(text),
        "accounts": accounts,
        "display": display,
        "refresh": refresh,
        "protection": protection,
    })
}

fn validate(operation: &Operation, config: &Config) -> Result<(), ExitCode> {
    match operation {
        Operation::AddAccount { account } | Operation::EditAccount { account } => {
            validate_account(account, config)
        }
        Operation::SetProtection { protection } if protection.enabled => {
            if let Some(endpoint) = protection
                .endpoint
                .as_deref()
                .filter(|endpoint| !endpoint.trim().is_empty())
            {
                validate_url(endpoint, "protection.endpoint")?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_account(account: &AccountInput, config: &Config) -> Result<(), ExitCode> {
    if let Some(problem) = crate::accounts::slug_problem(&account.id) {
        return Err(fail(&problem));
    }
    if !providers::PROVIDER_IDS.contains(&account.provider.as_str()) {
        return Err(fail("account.provider is not supported"));
    }
    let reference = account
        .credential
        .reference()
        .map_err(|error| fail(&error))?;
    let unchanged = config
        .accounts
        .iter()
        .find(|old| old.id.as_str() == account.id)
        .is_some_and(|old| {
            old.credential.kind == reference.kind && old.credential.name == reference.name
        });
    if !unchanged {
        crate::accounts::credential_name(reference.kind, reference.name.clone())?;
        if reference.kind == CredentialKind::File
            && !reference
                .name
                .as_deref()
                .is_some_and(|name| Path::new(name).is_absolute())
        {
            return Err(fail("credential.name must be an absolute file path"));
        }
    }
    let options: Vec<_> = account
        .options
        .iter()
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    if let Some(problem) = crate::accounts::options_problem(&account.provider, &options) {
        return Err(fail(&problem));
    }
    let base_url = account
        .options
        .get("base_url")
        .filter(|value| !value.trim().is_empty());
    if let Some(base_url) = base_url {
        validate_url(base_url, "account.options.base_url")?;
    }
    if account.provider == "newapi" {
        if base_url.is_none() {
            return Err(fail("New API requires options.base_url"));
        }
        let mode = account.options.get("mode").map(String::as_str);
        let mode_allowed = match mode {
            Some(mode) => providers::newapi::Mode::resolve(Some(mode), None).is_ok(),
            None => config
                .accounts
                .iter()
                .any(|old| old.id.as_str() == account.id && old.options.get("mode").is_none()),
        };
        if !mode_allowed {
            return Err(fail("New API options.mode must be account or token"));
        }
    }
    if account.provider == "antigravity"
        && let Some(mode) = account.options.get("mode")
        && providers::antigravity::Mode::resolve(Some(mode)).is_err()
    {
        return Err(fail("Antigravity options.mode must be command or http"));
    }
    if account.provider == "magpie"
        && !account
            .options
            .get("upstream")
            .and_then(|upstream| upstream.split_once('/'))
            .is_some_and(|(provider, kind)| {
                !provider.trim().is_empty() && !kind.trim().is_empty() && !kind.contains('/')
            })
    {
        return Err(fail(
            "Magpie requires options.upstream in provider/kind form",
        ));
    }
    Ok(())
}

fn validate_url(value: &str, field: &str) -> Result<(), ExitCode> {
    match url::Url::parse(value) {
        Ok(url) if matches!(url.scheme(), "http" | "https") && url.host_str().is_some() => Ok(()),
        _ => Err(fail(&format!(
            "{field} must be an absolute HTTP or HTTPS URL"
        ))),
    }
}

fn check_keychain(provider: &str) -> ExitCode {
    let name = match provider {
        "qianwen" => "qianwen-cli/cli_credentials",
        "antigravity" => "gemini/antigravity",
        _ => return fail("this provider has no known keychain credential"),
    };
    let paths = Paths::from_env();
    let reference = CredentialRef {
        kind: CredentialKind::Keychain,
        name: Some(name.to_string()),
    };
    match credential::resolve(&reference, &paths.secrets_file(), jiff::Timestamp::now()) {
        Ok(credential) if credential.access_token.is_some() => ExitCode::SUCCESS,
        Ok(_) => fail("the keychain entry has no usable credential"),
        Err(error) => fail(&error.message),
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("error: {}", redact(message));
    ExitCode::from(2)
}
