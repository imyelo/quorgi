//! `quorgi accounts`: what is configured, how to add one, and what an adapter sees.
//!
//! Three subcommands, each with one job:
//!
//! - `list` reads `config.toml` and prints the accounts in declaration order. It is a
//!   read: it never creates the data layout and never contacts a provider.
//! - `add` writes one `[[accounts]]` table with `toml_edit`, after checking that the
//!   provider exists, the id is a slug and unused, the credential has the shape its
//!   kind needs, and every `options` key is one the provider reads. It writes only
//!   `config.toml`: the secret store is the user's to fill, and `doctor` already warns
//!   when its permissions are too open.
//! - `discover` asks the providers' discovery functions for candidates and prints
//!   them. It creates nothing. The one request it may make is the explicit GET to the
//!   local magpie service; the tab bar remains the only implicit query (C1).
//!
//! Exit codes are C22's: `0` for a successful read or discovery (an unreachable
//! magpie is a per-source note, not a failure), `2` for a config or IO hard error and
//! for an `add` that would make the configuration invalid. `1` belongs to a refresh
//! where an account failed; no command here refreshes one.
//!
//! Nothing in any output is a credential value (C24): a source is named by variable,
//! secret key or path, and `list` shows option keys without their values.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use quorgi_core::accounts::{
    AccountView, CandidateView, CredentialView, OptionView, SourceStatus, SourceView,
    render_discovery_json, render_discovery_text, render_list_json, render_list_text,
};
use quorgi_core::config::{self, Config, NewAccount};
use quorgi_core::domain::{Account, CredentialKind, CredentialRef};
use quorgi_core::paths::Paths;
use quorgi_core::redact::redact;
use quorgi_providers as providers;
use quorgi_providers::discover::{self, Availability, Context};
use quorgi_providers::http::ReqwestClient;

const USAGE: &str = "usage: quorgi accounts list [--json]\n       quorgi accounts add --id <id> --provider <provider> [--label <label>] [--credential-kind env|secret|file|keychain|managed|none] [--credential-name <name>] [--option key=value]...\n       quorgi accounts discover [--json]";

/// Where discovery looks for the local magpie service unless told otherwise.
const MAGPIE_URL_VAR: &str = "QUORGI_MAGPIE_URL";

pub fn run(arguments: impl Iterator<Item = String>) -> ExitCode {
    let mut arguments = arguments;
    let Some(subcommand) = arguments.next() else {
        return usage_error("missing accounts subcommand");
    };

    match subcommand.as_str() {
        "list" => list(arguments),
        "add" => add(arguments),
        "discover" => discover_command(arguments),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        other => usage_error(&format!("unknown accounts subcommand \"{other}\"")),
    }
}

// --- list ---------------------------------------------------------------------

fn list(arguments: impl Iterator<Item = String>) -> ExitCode {
    let json = match json_flag(arguments) {
        Ok(json) => json,
        Err(code) => return code,
    };

    let paths = Paths::from_env();
    let config = match read_config(&paths) {
        Ok(Some(config)) => config,
        Ok(None) => {
            if json {
                println!("{}", render_list_json(&[]));
            } else {
                println!(
                    "no accounts configured (no config file at {})",
                    paths.config_file().display()
                );
            }
            return ExitCode::SUCCESS;
        }
        Err(code) => return code,
    };

    let accounts: Vec<AccountView> = config
        .accounts
        .iter()
        .map(AccountView::from_account)
        .collect();

    if json {
        println!("{}", render_list_json(&accounts));
    } else if accounts.is_empty() {
        println!(
            "no accounts configured in {}",
            paths.config_file().display()
        );
    } else {
        println!("{}", render_list_text(&accounts));
    }

    ExitCode::SUCCESS
}

/// `--json` is the only option these read-only subcommands take.
fn json_flag(arguments: impl Iterator<Item = String>) -> Result<bool, ExitCode> {
    let mut json = false;
    for argument in arguments {
        match argument.as_str() {
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return Err(usage_error(&format!("unknown option \"{flag}\"")));
            }
            other => {
                return Err(usage_error(&format!("unexpected argument \"{other}\"")));
            }
        }
    }
    Ok(json)
}

// --- add ----------------------------------------------------------------------

#[derive(Debug, Default)]
struct AddArgs {
    id: Option<String>,
    provider: Option<String>,
    label: Option<String>,
    kind: Option<String>,
    credential_name: Option<String>,
    options: Vec<(String, String)>,
}

fn add(arguments: impl Iterator<Item = String>) -> ExitCode {
    let parsed = match parse_add(arguments) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let Some(id) = parsed.id else {
        return usage_error("--id is required");
    };
    let Some(provider) = parsed.provider else {
        return usage_error("--provider is required");
    };

    if !providers::PROVIDER_IDS.contains(&provider.as_str()) {
        return refuse(
            "--provider",
            &format!(
                "\"{provider}\" is not a provider this build registers; known providers: {}",
                providers::PROVIDER_IDS.join(", ")
            ),
        );
    }
    if let Some(problem) = slug_problem(&id) {
        return refuse("--id", &problem);
    }

    let paths = Paths::from_env();
    let path = paths.config_file();
    let _lock = match config::ConfigLock::acquire(&path, Duration::from_secs(5)) {
        Ok(Some(lock)) => lock,
        Ok(None) => return hard("configuration is being changed by another process; retry"),
        Err(error) => return hard(&format!("cannot lock {}: {error}", path.display())),
    };
    let config = match read_config(&paths) {
        Ok(Some(config)) => config,
        Ok(None) => Config::default(),
        Err(code) => return code,
    };

    if let Some(existing) = config
        .accounts
        .iter()
        .find(|account| account.id.as_str() == id)
    {
        return refuse(
            "--id",
            &format!(
                "\"{id}\" already names the {} account in {}; choose another id",
                existing.provider,
                path.display()
            ),
        );
    }

    let label = match parsed.label {
        Some(label) if label.trim().is_empty() => {
            return refuse("--label", "a label must not be empty");
        }
        Some(label) => label,
        None => id.clone(),
    };

    let kind = match parsed.kind.as_deref().unwrap_or("none") {
        "env" => CredentialKind::Env,
        "secret" => CredentialKind::Secret,
        "file" => CredentialKind::File,
        "keychain" => CredentialKind::Keychain,
        "managed" => CredentialKind::Managed,
        "none" => CredentialKind::None,
        other => {
            return refuse(
                "--credential-kind",
                &format!(
                    "\"{other}\" is not a kind; expected one of: env, secret, file, keychain, managed, none"
                ),
            );
        }
    };

    let name = match credential_name(kind, parsed.credential_name) {
        Ok(name) => name,
        Err(code) => return code,
    };
    if let Some(problem) = options_problem(&provider, &parsed.options) {
        return refuse("--option", &problem);
    }

    let (existing, existed) = match std::fs::read_to_string(&path) {
        Ok(text) => (text, true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (String::new(), false),
        Err(error) => return hard(&format!("cannot read {}: {error}", path.display())),
    };

    let new = NewAccount {
        id: &id,
        provider: &provider,
        label: &label,
        credential: CredentialRef {
            kind,
            name: name.clone(),
        },
        options: &parsed.options,
        enabled: true,
    };

    let text = match config::append_account(&existing, &path, &new) {
        Ok(text) => text,
        Err(error) => return hard(&error.to_string()),
    };

    // Validate the complete document, not just the block that was appended: this is
    // the same parser `doctor` uses, so a file `add` writes cannot surprise it.
    if let Err(error) = config::parse(&text, &path, providers::PROVIDER_IDS) {
        return hard(&format!("refusing to write an invalid config\n{error}"));
    }

    if let Err(error) = config::write_atomic(&path, &text) {
        return hard(&format!("cannot write {}: {error}", path.display()));
    }

    if let Err(error) = reparse(&path) {
        // The serializer produced something the parser rejects. Put the previous file
        // back rather than leave a broken config behind, and say what happened.
        let restored = if existed {
            config::write_atomic(&path, &existing)
        } else {
            std::fs::remove_file(&path)
        };
        let detail = match restored {
            Ok(()) => "the previous file was restored",
            Err(_) => "the previous file could not be restored; inspect it by hand",
        };
        return hard(&format!("{error}\n{detail}"));
    }

    println!("added: {id} ({provider})");
    println!("config: {}", path.display());
    match kind {
        CredentialKind::Env => println!(
            "credential: env {name}; quorgi reads that variable and never writes it — set it where quorgi runs",
            name = name.as_deref().unwrap_or_default()
        ),
        CredentialKind::Secret => {
            println!(
                "credential: secret key \"{}\"",
                name.as_deref().unwrap_or_default()
            );
            println!(
                "secret: add {name} = \"<token>\" to {} yourself; quorgi never writes that file, and `quorgi doctor` warns when it is readable by anyone else",
                paths.secrets_file().display(),
                name = name.as_deref().unwrap_or_default()
            );
        }
        CredentialKind::File => println!(
            "credential: file {}; quorgi reads it and never writes it",
            name.as_deref().unwrap_or_default()
        ),
        CredentialKind::Keychain => println!(
            "credential: keychain {}; quorgi reads it from the OS keychain",
            name.as_deref().unwrap_or_default()
        ),
        CredentialKind::Managed => println!(
            "credential: managed {}; run `quorgi auth login {id}` to obtain it",
            name.as_deref().unwrap_or_default()
        ),
        CredentialKind::None => {
            println!("credential: none; this account is queried without a secret")
        }
    }

    ExitCode::SUCCESS
}

/// Parses the explicit flags. There is deliberately no prompt: a script and a person
/// pass the same arguments.
fn parse_add(arguments: impl Iterator<Item = String>) -> Result<AddArgs, ExitCode> {
    let mut arguments = arguments;
    let mut parsed = AddArgs::default();

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--id" => single(&mut parsed.id, value(&mut arguments, "--id")?, "--id")?,
            "--provider" => single(
                &mut parsed.provider,
                value(&mut arguments, "--provider")?,
                "--provider",
            )?,
            "--label" => single(
                &mut parsed.label,
                value(&mut arguments, "--label")?,
                "--label",
            )?,
            "--credential-kind" => single(
                &mut parsed.kind,
                value(&mut arguments, "--credential-kind")?,
                "--credential-kind",
            )?,
            "--credential-name" => single(
                &mut parsed.credential_name,
                value(&mut arguments, "--credential-name")?,
                "--credential-name",
            )?,
            "--option" => {
                let raw = value(&mut arguments, "--option")?;
                let Some((key, setting)) = raw.split_once('=') else {
                    return Err(usage_error(&format!(
                        "--option expects key=value, not \"{raw}\""
                    )));
                };
                let key = key.trim();
                if key.is_empty() {
                    return Err(usage_error("--option needs a key before the \"=\""));
                }
                if parsed.options.iter().any(|(existing, _)| existing == key) {
                    return Err(usage_error(&format!(
                        "--option {key} was given twice; keep one value"
                    )));
                }
                parsed.options.push((key.to_string(), setting.to_string()));
            }
            flag if flag.starts_with('-') => {
                return Err(usage_error(&format!("unknown option \"{flag}\"")));
            }
            other => {
                return Err(usage_error(&format!(
                    "accounts add takes flags only (got \"{other}\")"
                )));
            }
        }
    }

    Ok(parsed)
}

fn value(arguments: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, ExitCode> {
    arguments
        .next()
        .ok_or_else(|| usage_error(&format!("{flag} needs a value")))
}

/// Records a flag that may appear once; a second time is a usage error rather than a
/// silent last-one-wins.
fn single(slot: &mut Option<String>, value: String, flag: &str) -> Result<(), ExitCode> {
    if slot.replace(value).is_some() {
        return Err(usage_error(&format!("{flag} was given twice")));
    }
    Ok(())
}

/// The credential's name, checked against the shape its kind needs.
pub(crate) fn credential_name(
    kind: CredentialKind,
    name: Option<String>,
) -> Result<Option<String>, ExitCode> {
    match kind {
        CredentialKind::None => match name {
            Some(_) => Err(refuse(
                "--credential-name",
                "must not be given when --credential-kind is none",
            )),
            None => Ok(None),
        },
        CredentialKind::Env => {
            let name = name.ok_or_else(|| {
                refuse(
                    "--credential-name",
                    "is required when --credential-kind is env",
                )
            })?;
            if !environment_name(&name) {
                return Err(refuse(
                    "--credential-name",
                    &format!(
                        "\"{name}\" is not an environment variable name (letters, digits and _, not starting with a digit)"
                    ),
                ));
            }
            Ok(Some(name))
        }
        CredentialKind::Secret => {
            let name = name.ok_or_else(|| {
                refuse(
                    "--credential-name",
                    "is required when --credential-kind is secret",
                )
            })?;
            if name.is_empty() || !name.chars().all(secret_key_char) {
                return Err(refuse(
                    "--credential-name",
                    &format!(
                        "\"{name}\" is not a secret key (TOML bare-key characters: letters, digits, _ and -)"
                    ),
                ));
            }
            Ok(Some(name))
        }
        CredentialKind::File => {
            let name = name.ok_or_else(|| {
                refuse(
                    "--credential-name",
                    "is required when --credential-kind is file",
                )
            })?;
            if name.trim().is_empty() {
                return Err(refuse("--credential-name", "a file path must not be empty"));
            }
            Ok(Some(name))
        }
        CredentialKind::Keychain => {
            let name = name.ok_or_else(|| {
                refuse(
                    "--credential-name",
                    "is required when --credential-kind is keychain (service/account)",
                )
            })?;
            let Some((service, account)) = name.rsplit_once('/') else {
                return Err(refuse(
                    "--credential-name",
                    "a keychain entry is named `service/account`",
                ));
            };
            if service.trim().is_empty() || account.trim().is_empty() {
                return Err(refuse(
                    "--credential-name",
                    "a keychain entry is named `service/account`, with both parts non-empty",
                ));
            }
            Ok(Some(name))
        }
        CredentialKind::Managed => {
            let name = name.ok_or_else(|| {
                refuse(
                    "--credential-name",
                    "is required when --credential-kind is managed",
                )
            })?;
            if name.trim().is_empty()
                || name == "."
                || name == ".."
                || name.starts_with('.')
                || name.contains('/')
                || name.contains('\\')
            {
                return Err(refuse(
                    "--credential-name",
                    "a managed credential name is one file-name component, not a path",
                ));
            }
            Ok(Some(name))
        }
    }
}

/// The options one provider reads, so `add` cannot write a key `doctor` will flag.
pub(crate) fn options_problem(provider: &str, options: &[(String, String)]) -> Option<String> {
    let known = providers::known_options(provider);
    for (key, _) in options {
        if !known.contains(&key.as_str()) {
            let known = if known.is_empty() {
                "none".to_string()
            } else {
                known.join(", ")
            };
            return Some(format!(
                "provider \"{provider}\" reads no option \"{key}\"; known options: {known}"
            ));
        }
    }
    None
}

pub(crate) fn slug_problem(id: &str) -> Option<String> {
    let bytes = id.as_bytes();
    let ugly = id.is_empty()
        || !bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
        || !bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        || !bytes.last().is_some_and(u8::is_ascii_alphanumeric);

    ugly.then(|| {
        format!(
            "\"{id}\" is not a slug: use lowercase letters, digits and hyphens, starting and ending with a letter or digit"
        )
    })
}

fn environment_name(name: &str) -> bool {
    let mut characters = name.chars();
    match characters.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn secret_key_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_' || character == '-'
}

/// Parses the file just written, so a successful exit means the bytes on disk are a
/// config this build can read.
fn reparse(path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("cannot re-read {}: {error}", path.display()))?;
    config::parse(&text, path, providers::PROVIDER_IDS)
        .map(|_| ())
        .map_err(|error| format!("the written config does not parse\n{error}"))
}

// --- discover -----------------------------------------------------------------

fn discover_command(arguments: impl Iterator<Item = String>) -> ExitCode {
    let json = match json_flag(arguments) {
        Ok(json) => json,
        Err(code) => return code,
    };

    let paths = Paths::from_env();
    let config = match read_config(&paths) {
        Ok(Some(config)) => config,
        Ok(None) => Config::default(),
        Err(code) => return code,
    };

    let home = environment_path("HOME");
    let codex_home = environment_path("CODEX_HOME");
    let magpie_base_url = environment_value(MAGPIE_URL_VAR)
        .unwrap_or_else(|| providers::magpie::DEFAULT_BASE_URL.to_string());

    let client = match ReqwestClient::new() {
        Ok(client) => client,
        Err(error) => return hard(&format!("cannot prepare the HTTP client: {error}")),
    };
    let context = Context {
        http: &client,
        home: home.as_deref(),
        codex_home: codex_home.as_deref(),
        magpie_base_url: &magpie_base_url,
    };

    let sources: Vec<SourceView> = providers::PROVIDER_IDS
        .iter()
        .map(|provider| {
            let report = discover::discover(provider, &context);
            source_view(report, &config.accounts)
        })
        .collect();

    if json {
        println!("{}", render_discovery_json(&sources));
    } else {
        println!("{}", render_discovery_text(&sources));
    }

    ExitCode::SUCCESS
}

/// Turns one adapter's answer into the printed row, adding which account already
/// covers each candidate. Coverage is a read of the config, never a creation.
fn source_view(report: discover::Report, accounts: &[Account]) -> SourceView {
    let (status, note) = match report.availability {
        Availability::Supported => (SourceStatus::Supported, None),
        Availability::Unsupported => (
            SourceStatus::Unsupported,
            Some("discovery is not supported by this build".to_string()),
        ),
        Availability::Unavailable(note) => (SourceStatus::Unavailable, Some(note)),
    };

    let candidates = report
        .candidates
        .iter()
        .map(|candidate| CandidateView {
            provider: candidate.provider.to_string(),
            source: candidate.source.clone(),
            suggested_id: candidate.suggested_id.clone(),
            credential: CredentialView::new(
                candidate.credential_kind,
                candidate.credential_name.clone(),
            ),
            options: candidate
                .options
                .iter()
                .map(|(key, value)| OptionView {
                    key: key.clone(),
                    value: value.clone(),
                })
                .collect(),
            covered_by: accounts
                .iter()
                .find(|account| covers(account, candidate))
                .map(|account| account.id.as_str().to_string()),
        })
        .collect();

    SourceView {
        provider: report.provider.to_string(),
        status,
        note,
        candidates,
    }
}

/// Whether `account` already reads the same source as `candidate`.
///
/// The provider and credential kind must match; a file is compared by canonical path
/// so `~/.codex/auth.json` and a symlink to it are one source, and the candidate's
/// required options must be the account's values (magpie's `upstream`).
fn covers(account: &Account, candidate: &discover::Candidate) -> bool {
    if account.provider.as_str() != candidate.provider
        || account.credential.kind != candidate.credential_kind
    {
        return false;
    }

    let same_credential = match (
        account.credential.name.as_deref(),
        candidate.credential_name.as_deref(),
    ) {
        (Some(existing), Some(found)) if candidate.credential_kind == CredentialKind::File => {
            canonical(existing) == canonical(found)
        }
        (Some(existing), Some(found)) => existing == found,
        (None, None) => true,
        _ => false,
    };
    if !same_credential {
        return false;
    }

    let default_base_url = match candidate.provider {
        "codex" => Some(providers::codex::DEFAULT_BASE_URL),
        "pen" => Some(providers::pen::DEFAULT_BASE_URL),
        "qianwen" => Some(providers::qianwen::DEFAULT_BASE_URL),
        "antigravity" => Some(providers::antigravity::DEFAULT_BASE_URL),
        _ => None,
    };
    if let Some(default) = default_base_url
        && let Some(existing) = account.option_text("base_url")
        && existing.trim_end_matches('/') != default.trim_end_matches('/')
    {
        return false;
    }

    candidate.options.iter().all(|(key, value)| {
        let existing = account.option_text(key);
        if candidate.provider == "magpie" && key == "base_url" {
            existing
                .as_deref()
                .unwrap_or(providers::magpie::DEFAULT_BASE_URL)
                .trim_end_matches('/')
                == value.trim_end_matches('/')
        } else {
            existing.as_deref() == Some(value.as_str())
        }
    })
}

fn canonical(path: &str) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path))
}

// --- Shared -------------------------------------------------------------------

fn read_config(paths: &Paths) -> Result<Option<Config>, ExitCode> {
    config::load(&paths.config_file(), providers::PROVIDER_IDS)
        .map_err(|error| hard(&error.to_string()))
}

fn environment_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn environment_value(name: &str) -> Option<String> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string_lossy().into_owned())
}

/// A hard error: config or IO (C22's 2). The message is redacted like every other
/// diagnostic; a value has no path into this command in the first place.
fn hard(message: &str) -> ExitCode {
    eprintln!("error: {}", redact(message));
    ExitCode::from(2)
}

/// A validation refusal names the field it is about, and exits 2 because the account
/// would make the configuration invalid.
fn refuse(field: &str, message: &str) -> ExitCode {
    eprintln!("error: {field}: {}", redact(message));
    ExitCode::from(2)
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("error: {message}\n{USAGE}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::{environment_name, options_problem, secret_key_char, slug_problem};

    #[test]
    fn slugs_are_lowercase_digits_and_inner_hyphens() {
        assert!(slug_problem("codex-work-2").is_none());
        for bad in [
            "",
            "Codex",
            "-codex",
            "codex-",
            "codex_work",
            "codex work",
            "codex/work",
        ] {
            assert!(slug_problem(bad).is_some(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn an_environment_name_starts_with_a_letter_or_underscore() {
        assert!(environment_name("OPENAI_API_KEY"));
        assert!(environment_name("_TOKEN"));
        assert!(!environment_name("1TOKEN"));
        assert!(!environment_name("A-B"));
        assert!(!environment_name(""));
    }

    #[test]
    fn secret_keys_are_toml_bare_key_characters() {
        for good in ["codex-work", "codex_work", "A1"] {
            assert!(good.chars().all(secret_key_char), "{good}");
        }
        for bad in ["codex.work", "codex work", "codex=work"] {
            assert!(!bad.chars().all(secret_key_char), "{bad}");
        }
    }

    #[test]
    fn only_a_providers_own_options_are_accepted() {
        assert!(options_problem("codex", &[("base_url".to_string(), "x".to_string())]).is_none());
        assert!(options_problem("codex", &[("region".to_string(), "eu".to_string())]).is_some());
        assert!(
            options_problem(
                "magpie",
                &[("upstream".to_string(), "zai/plan".to_string())]
            )
            .is_none()
        );
    }
}
