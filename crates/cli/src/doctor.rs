//! `quorgi doctor`: why an account is not giving numbers, from files quorgi already has.
//!
//! The command is a **read**. It opens the config, the secret store's metadata, the
//! snapshots and the coordination state, and it never constructs an HTTP client, never
//! takes a lock and never writes anything — not even the directory layout that every
//! other command creates on start. A live answer is `accounts test <id>`'s job, and the
//! report says so with its own check (`network.none`) rather than in prose only.
//!
//! Its value is naming the trap in one line: a `base_url` whose path is a wrong guess
//! about where the API lives (or a redundant one worth knowing about), an `sk-` key in
//! NewAPI's account mode or an access token in its token mode, a token whose `exp` has
//! passed while the stored status just says `unauthenticated`, a secret store every
//! process on the machine can read. Each of those was a real afternoon; each is one
//! check here.
//!
//! # Shape
//!
//! The filesystem and config checks come first, once per run. Then one block per
//! declared account — enabled or not — with the checks that account earns. The verdict
//! is the first column of every line, so a reader scans for `warn` and `fail`, and the
//! summary repeats how many there were.
//!
//! `--json` flattens the same rows into [`quorgi_core::doctor`]'s open list. Because
//! the envelope has no account field, a per-account row's detail is prefixed with its
//! account id there; the text shape does not need that, since a block heading already
//! says which account it is.
//!
//! # What is never printed
//!
//! A credential's value never appears, in any output, in any check (C24). A source is
//! named the way a person can act on it — a path, a variable name, a secret key — and
//! a provider's own error text goes through the redactor before it is quoted.

use std::path::Path;
use std::process::ExitCode;

use jiff::Timestamp;

use quorgi_core::config::{self, Config};
use quorgi_core::credential::{self, StoredCredential};
use quorgi_core::doctor::{Check, Report, Verdict};
use quorgi_core::domain::{Account, CredentialKind, Failure, Status};
use quorgi_core::paths::Paths;
use quorgi_core::plugin;
use quorgi_core::precondition::{self, Facts};
use quorgi_core::redact::{Redactor, redact};
use quorgi_core::setup;
use quorgi_core::state::{PUBLIC_IP_TTL_SECS, StateStore, StoredState};
use quorgi_core::store::{SnapshotStore, StoredSnapshot};
use quorgi_providers as providers;
use quorgi_providers::newapi::Mode;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

/// How long before a token's `exp` a warning is worth printing.
///
/// An hour is roughly one refresh cycle of the slowest provider plus the time a person
/// needs to reopen the tool that owns the token, so it is "soon" in the sense that
/// matters: act now or the next failure is yours.
const EXPIRING_SOON_SECS: i64 = 3_600;

/// The mode a secret store must have. Readable by its owner and by nobody else.
const SECRETS_MODE: u32 = 0o600;

const USAGE: &str = "usage: quorgi doctor [--json]";

/// One account's block: the heading and the rows it earned.
struct Block {
    id: String,
    label: String,
    provider: String,
    enabled: bool,
    checks: Vec<Check>,
}

pub fn run(arguments: impl Iterator<Item = String>) -> ExitCode {
    let mut json = false;
    for argument in arguments {
        match argument.as_str() {
            "--json" => json = true,
            flag if flag.starts_with('-') => {
                return usage_error(&format!("unknown option \"{flag}\""));
            }
            other => {
                return usage_error(&format!(
                    "doctor takes no arguments (got \"{other}\"); it diagnoses every account"
                ));
            }
        }
    }

    let paths = Paths::from_env();
    let now = Timestamp::now();

    let mut files = Vec::new();
    let mut config_checks = Vec::new();
    let config = read_config(&paths, &mut files, &mut config_checks);
    let accounts = config.as_ref().map(|config| &config.accounts[..]);

    file_checks(&paths, accounts, &mut files);
    config_checks.push(keybinding_check(config.as_ref()));

    let state = StateStore::new(paths.state_file()).inspect();
    config_checks.extend(precondition_check(config.as_ref(), &state, now));

    let mut blocks = Vec::new();
    if let Some(config) = &config {
        let store = SnapshotStore::new(paths.snapshots_dir());

        for account in &config.accounts {
            blocks.push(block(
                account,
                config,
                &store,
                &state,
                &paths.secrets_file(),
                now,
            ));
        }
    }

    let network = network_check();
    let report = flatten(&files, &config_checks, &blocks, &network);
    let code = report.exit_code();

    if json {
        println!("{}", report.render_json());
    } else {
        print_text(&files, &config_checks, &blocks, &network, &report);
    }

    ExitCode::from(code)
}

// --- Config -------------------------------------------------------------------

/// Reads and validates the config, filling the file-level and config-level checks.
///
/// A config that cannot be read or does not parse is a **fatal** check: there is
/// nothing after it to diagnose, and C35 gives that exit code 2. A config that parses
/// but is rejected field by field is an ordinary `fail`: the fields can be named, so
/// the run has done its job and the code is 1. No config at all is not an error — it
/// is an empty product, and the check says so as a warning.
fn read_config(
    paths: &Paths,
    files: &mut Vec<Check>,
    config_checks: &mut Vec<Check>,
) -> Option<Config> {
    let path = paths.config_file();

    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            files.push(Check::warn(
                "file.config",
                format!(
                    "no config file at {}; nothing is configured",
                    path.display()
                ),
            ));
            config_checks.push(Check::skip("config.valid", "no config file to validate"));
            return None;
        }
        Err(error) => {
            files.push(Check::fatal(
                "file.config",
                format!("cannot read {}: {error}", path.display()),
            ));
            config_checks.push(Check::skip(
                "config.valid",
                "the config file could not be read, so nothing was validated",
            ));
            return None;
        }
    };
    files.push(Check::ok("file.config", path.display().to_string()));

    let config = match config::parse(&text, &path, providers::PROVIDER_IDS) {
        Ok(config) => config,
        Err(error) if error.field == "<toml syntax>" => {
            config_checks.push(Check::fatal(
                "config.valid",
                format!(
                    "line {} of {} is not TOML: {}",
                    error.line,
                    path.display(),
                    error.detail
                ),
            ));
            return None;
        }
        Err(error) => {
            config_checks.push(Check::fail(
                "config.valid",
                format!("line {}: {}: {}", error.line, error.field, error.detail),
            ));
            return None;
        }
    };

    let enabled = config
        .accounts
        .iter()
        .filter(|account| account.enabled)
        .count();
    config_checks.push(Check::ok(
        "config.valid",
        format!(
            "{} ({enabled} enabled), {}",
            count(config.accounts.len(), "account"),
            count(config.providers.len(), "provider section")
        ),
    ));
    config_checks.push(fields_check(&text));

    Some(config)
}

/// Names every field this build ignores, so a typo is a line rather than a mystery.
fn fields_check(text: &str) -> Check {
    let unknown = config::unknown_fields(text, providers::PROVIDER_IDS, providers::known_options);
    if unknown.is_empty() {
        return Check::ok("config.fields", "every field is known to this build");
    }

    let named: Vec<String> = unknown
        .iter()
        .map(|field| format!("{} (line {})", field.field, field.line))
        .collect();
    Check::fail(
        "config.fields",
        format!(
            "this build ignores {}; a misspelt field has no effect",
            named.join(", ")
        ),
    )
}

/// Whether the key `setup` chose is one the user can actually press.
///
/// Two failures are invisible until the popup does not open: another
/// `[[keys.command]]` in the same file claims the key, or the key is one Herdr already
/// binds — the built-in wins. `[pane] key` unset means setup has not chosen a key, and
/// there is nothing to judge.
fn keybinding_check(config: Option<&Config>) -> Check {
    const ID: &str = "pane.keybinding";

    // The binding that fires is the one in Herdr's file, so that is what we judge;
    // quorgi's configured key only tells us whether the file is stale.
    let configured = config.and_then(|config| config.pane.key.as_deref());

    let path = match super::herdr_config_path(None) {
        Ok(path) => path,
        Err(message) => return Check::skip(ID, message),
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Check::skip(
                ID,
                format!(
                    "{} is absent; setup has not written a keybinding",
                    path.display()
                ),
            );
        }
        Err(error) => {
            return Check::skip(ID, format!("cannot read {}: {error}", path.display()));
        }
    };

    let bindings = match setup::keybindings(&text, &path) {
        Ok(bindings) => bindings,
        Err(error) => return Check::skip(ID, error.detail),
    };
    let Some(ours) = bindings
        .iter()
        .find(|binding| binding.command.as_deref() == Some(plugin::ACTION_COMMAND))
    else {
        return Check::skip(
            ID,
            format!(
                "{} has no [[keys.command]] for {}; run `quorgi setup --apply`",
                path.display(),
                plugin::ACTION_COMMAND
            ),
        );
    };

    let Some(key) = ours.key.as_deref() else {
        return Check::warn(
            ID,
            format!(
                "the {} binding in {} has no key, so nothing can fire it; run `quorgi setup --apply`",
                plugin::ACTION_COMMAND,
                path.display()
            ),
        );
    };

    let stale = match configured {
        Some(configured) if configured != key => format!(
            " (quorgi's config asks for {configured}, but the file is what fires; run `quorgi setup --apply` to rewrite it)"
        ),
        _ => String::new(),
    };

    if let Some(other) = bindings.iter().find(|binding| {
        binding.command.as_deref() != Some(plugin::ACTION_COMMAND)
            && binding.key.as_deref() == Some(key)
    }) {
        let owner = other
            .command
            .as_deref()
            .map_or("a binding with no command".to_string(), |command| {
                format!("command \"{command}\"")
            });
        return Check::fail(
            ID,
            format!(
                "{key} is also bound by another [[keys.command]] ({owner}); Herdr runs one of them, so {} may never fire{stale}",
                plugin::ACTION_COMMAND
            ),
        );
    }

    if plugin::is_builtin_key(key) {
        return Check::warn(
            ID,
            format!(
                "{key} is a Herdr {} built-in default, so the built-in wins and {} never fires; choose a free key such as {} in [pane] key{stale}",
                plugin::MIN_HERDR_VERSION,
                plugin::ACTION_COMMAND,
                plugin::KEY
            ),
        );
    }

    Check::ok(
        ID,
        format!(
            "{key} is free: no Herdr {} default and no other [[keys.command]] uses it{stale}",
            plugin::MIN_HERDR_VERSION
        ),
    )
}

/// The precondition as configured and as last resolved: what would stop a refresh.
///
/// Doctor never asks an echo endpoint — that is this command's contract, and
/// `network.none` says so — so the verdict here is the one the memo's last answer
/// gives, with the moment that answer arrived. With no memo nothing has been resolved
/// yet and the row is a `skip`: a person has to run `get` or `refresh` before there is
/// an answer to read.
///
/// The row appears only when a precondition is configured; without one there is nothing
/// to judge.
fn precondition_check(
    config: Option<&Config>,
    state: &StoredState,
    now: Timestamp,
) -> Option<Check> {
    const ID: &str = "precondition.public_ip";

    let settings = config?.precondition.as_ref()?;
    let condition = settings.public_ip.as_ref()?;

    let expect: Vec<String> = condition.expect.iter().map(ToString::to_string).collect();
    let mut configured = format!("expect {}", expect.join(", "));
    if let Some(endpoint) = condition.endpoint.as_deref() {
        configured.push_str(&format!(", endpoint {endpoint}"));
    }

    let memo = match state {
        StoredState::Loaded(state) => state.public_ip_memo(),
        StoredState::Absent | StoredState::Unreadable(_) | StoredState::Corrupt => None,
    };

    let Some(memo) = memo else {
        return Some(Check::skip(
            ID,
            format!(
                "{configured}; no public address is known yet — doctor makes no requests, so the next get or refresh resolves it"
            ),
        ));
    };

    let age = now.as_second().saturating_sub(memo.at.as_second()).max(0) as u64;
    let resolved = format!(
        "{configured}; the last answer was {} at {} ({} ago, {})",
        memo.address,
        memo.at,
        duration(age as i64),
        if memo.is_fresh(now, PUBLIC_IP_TTL_SECS) {
            "reused by the next implicit refresh"
        } else {
            "older than the memo, so the next implicit refresh asks again"
        }
    );

    Some(
        match precondition::evaluate(
            Some(settings),
            &Facts {
                public_ip: Some(memo.address),
            },
        ) {
            precondition::Verdict::Pass => {
                Check::ok(ID, format!("{resolved}; every refresh may run"))
            }
            precondition::Verdict::Hold { reason } => {
                Check::warn(ID, format!("{resolved}; refreshes are held: {reason}"))
            }
        },
    )
}

// --- Files --------------------------------------------------------------------

/// Paths and permissions of the four places quorgi keeps things (PRD §4.4).
fn file_checks(paths: &Paths, accounts: Option<&[Account]>, files: &mut Vec<Check>) {
    files.push(secrets_check(&paths.secrets_file()));

    let cache = paths.cache_dir();
    files.push(if cache.is_dir() {
        Check::ok("file.cache", cache.display().to_string())
    } else {
        Check::skip(
            "file.cache",
            format!(
                "{} is absent; nothing has been refreshed yet",
                cache.display()
            ),
        )
    });

    files.push(snapshots_check(
        &SnapshotStore::new(paths.snapshots_dir()),
        accounts,
    ));

    files.push(match StateStore::new(paths.state_file()).inspect() {
        StoredState::Absent => Check::skip(
            "file.state",
            format!(
                "{} is absent; no attempt is recorded",
                paths.state_file().display()
            ),
        ),
        StoredState::Unreadable(detail) => Check::warn(
            "file.state",
            format!(
                "cannot read {}: {detail}; scheduling treats it as empty",
                paths.state_file().display()
            ),
        ),
        StoredState::Corrupt => Check::warn(
            "file.state",
            format!(
                "{} is not valid state; scheduling treats it as empty and one extra refresh is spent",
                paths.state_file().display()
            ),
        ),
        StoredState::Loaded(_) => Check::ok("file.state", paths.state_file().display().to_string()),
    });
}

/// The secret store's path and its mode. Its contents are never read here.
fn secrets_check(path: &Path) -> Check {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Check::skip("file.secrets", format!("{} is absent", path.display()));
        }
        Err(error) => {
            return Check::warn(
                "file.secrets",
                format!("cannot inspect {}: {error}", path.display()),
            );
        }
    };

    #[cfg(unix)]
    {
        let mode = metadata.permissions().mode() & 0o777;
        if mode == SECRETS_MODE {
            Check::ok("file.secrets", format!("{} (mode 0600)", path.display()))
        } else {
            Check::warn(
                "file.secrets",
                format!(
                    "{} has mode {mode:04o}; it should be 0600, readable only by its owner",
                    path.display()
                ),
            )
        }
    }

    #[cfg(not(unix))]
    {
        let _ = metadata;
        Check::skip(
            "file.secrets",
            format!(
                "{} exists; permissions are not checked on this platform",
                path.display()
            ),
        )
    }
}

/// One check over every declared account's snapshot file: present, or explainable.
///
/// A file that exists but cannot be read or parsed is a failure rather than a skip:
/// quorgi treats it as absent, so the last good numbers are gone and only a refresh
/// brings them back. That is worth the exit code.
fn snapshots_check(store: &SnapshotStore, accounts: Option<&[Account]>) -> Check {
    let Some(accounts) = accounts else {
        return Check::skip("file.snapshots", "no accounts to look for");
    };

    let mut present = 0;
    let mut broken = Vec::new();
    for account in accounts {
        match store.inspect(&account.id) {
            StoredSnapshot::Loaded(_) => present += 1,
            StoredSnapshot::Absent => {}
            StoredSnapshot::Unreadable(detail) => broken.push(format!(
                "{} cannot be read ({detail})",
                store.path(&account.id).display()
            )),
            StoredSnapshot::Corrupt => broken.push(format!(
                "{} is not a snapshot for this account",
                store.path(&account.id).display()
            )),
        }
    }

    if !broken.is_empty() {
        return Check::fail(
            "file.snapshots",
            format!(
                "{}; quorgi treats it as absent, so a refresh is needed",
                broken.join("; ")
            ),
        );
    }

    Check::ok(
        "file.snapshots",
        format!(
            "snapshot present for {present} of {} in {}",
            count(accounts.len(), "account"),
            store.dir().display()
        ),
    )
}

// --- Accounts -----------------------------------------------------------------

/// Every check one account earns, in reading order.
fn block(
    account: &Account,
    config: &Config,
    store: &SnapshotStore,
    state: &StoredState,
    secrets: &Path,
    now: Timestamp,
) -> Block {
    let stored = store.inspect(&account.id);
    let read = credential::read(&account.credential, secrets);
    let token = read
        .as_ref()
        .ok()
        .and_then(|stored: &StoredCredential| stored.access_token.as_deref());
    // A credential file may record the account id, which is the fallback a NewAPI
    // account reads when the config repeats no user id.
    let credential_id = read
        .as_ref()
        .ok()
        .and_then(|stored: &StoredCredential| stored.account_id.as_deref());
    // The token itself is the one value a stored error must never repeat. The adapters
    // already redact what they send, but this file may have been written by an older
    // build, so the known secret is removed again here rather than trusted.
    let redactor = match token {
        Some(token) => Redactor::new().with_secret(token.to_string()),
        None => Redactor::new(),
    };

    let mut checks = Vec::new();

    if !account.enabled {
        checks.push(Check::skip(
            "account.enabled",
            "disabled in config; get and refresh skip it",
        ));
    }

    checks.push(credential_check(account, secrets, &read));
    checks.push(expiry_check(
        token,
        read.as_ref().ok().and_then(|stored| stored.expires_at),
        account,
        now,
    ));
    checks.push(status_check(&stored, &redactor));
    checks.push(last_success_check(&stored, config, account, now));
    if let Some(reason) =
        unauthenticated_reason(&stored, account, secrets, &read, token, now, &redactor)
    {
        checks.push(Check::fail("account.unauthenticated_reason", reason));
    }
    if let Some(check) = base_url_check(account) {
        checks.push(check);
    }
    if let Some(check) = newapi_mode_check(account, token, credential_id) {
        checks.push(check);
    }
    if let Some(check) = antigravity_mode_check(account) {
        checks.push(check);
    }
    if let Some(check) = newapi_unlimited_check(account, credential_id, &stored) {
        checks.push(check);
    }
    checks.push(policy_check(config, account));
    checks.push(backoff_check(state, account));

    Block {
        id: account.id.as_str().to_string(),
        label: account.label.clone(),
        provider: account.provider.as_str().to_string(),
        enabled: account.enabled,
        checks,
    }
}

/// Where the credential comes from — a name, never a value — and whether it reads.
fn credential_check(
    account: &Account,
    secrets: &Path,
    read: &Result<StoredCredential, Failure>,
) -> Check {
    let source = source(account, secrets);
    match read {
        Ok(stored) => {
            let detail = match account.credential.kind {
                CredentialKind::None => format!("{source}: no credential is needed"),
                _ if stored.access_token.is_some() => format!("{source}: readable"),
                _ => format!("{source}: readable, but it holds no token"),
            };
            Check::ok("account.credential", detail)
        }
        Err(failure) => Check::fail(
            "account.credential",
            format!("{source}: {}", redact(&failure.message)),
        ),
    }
}

/// The credential's origin in the terms a person edits it by.
fn source(account: &Account, secrets: &Path) -> String {
    let name = account.credential.name.as_deref();
    match account.credential.kind {
        CredentialKind::File => match name {
            Some(path) => format!("kind = file, {path}"),
            None => "kind = file, no path configured".to_string(),
        },
        CredentialKind::Env => match name {
            Some(name) => format!("kind = env, variable {name}"),
            None => "kind = env, no variable configured".to_string(),
        },
        CredentialKind::Secret => match name {
            Some(name) => format!("kind = secret, key \"{name}\" in {}", secrets.display()),
            None => format!("kind = secret, no key configured in {}", secrets.display()),
        },
        CredentialKind::Keychain => match name {
            Some(name) => format!("kind = keychain, entry {name}"),
            None => "kind = keychain, no entry configured".to_string(),
        },
        CredentialKind::Managed => {
            let path = credential::managed_path(&account.credential, secrets)
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| "no name configured".to_string());
            format!("kind = managed, {path}")
        }
        CredentialKind::None => "kind = none".to_string(),
    }
}

/// When the token expires, if the token itself says.
///
/// A token that is not a JWT cannot be judged: it is `skip`, not `ok`, so a reader
/// knows the question was not answered rather than answered well.
///
/// A provider whose source owns its own login never fails this check. Its refresh runs
/// that login and renews the token on the way, so an expired entry costs the plan name
/// and nothing else — the failure belongs to the credential, not to the account.
fn expiry_check(
    token: Option<&str>,
    stated: Option<Timestamp>,
    account: &Account,
    now: Timestamp,
) -> Check {
    let kind = account.credential.kind;
    let self_renewing = providers::credential_need(account.provider.as_str())
        == providers::CredentialNeed::Optional;
    let stated_expiry = stated;
    let expiry = stated_expiry.or_else(|| token.and_then(credential::expiry));
    let Some(expiry) = expiry else {
        return Check::skip(
            "account.token",
            if token.is_some() {
                "the credential states no expiry and the token is not a JWT"
            } else {
                "no token to read an expiry from"
            },
        );
    };

    let remaining = expiry.as_second() - now.as_second();
    if remaining <= 0 && self_renewing {
        Check::warn(
            "account.token",
            format!(
                "expired at {expiry} ({} ago); this provider renews it itself, so only the plan name is missing until then",
                duration(-remaining)
            ),
        )
    } else if remaining <= 0 {
        Check::fail(
            "account.token",
            format!(
                "expired at {expiry} ({} ago); quorgi does not refresh tokens{}",
                duration(-remaining),
                match kind {
                    CredentialKind::Managed => {
                        "; run `quorgi auth login` for this account"
                    }
                    CredentialKind::Keychain => "; run the owning tool's login again",
                    _ => "",
                }
            ),
        )
    } else if remaining <= EXPIRING_SOON_SECS {
        Check::warn(
            "account.token",
            format!(
                "expires at {expiry} (in {}); {}",
                duration(remaining),
                if self_renewing {
                    "this provider renews it itself; only the plan name would lapse"
                } else {
                    renew_hint(kind)
                }
            ),
        )
    } else {
        Check::ok(
            "account.token",
            format!("expires at {expiry} (in {})", duration(remaining)),
        )
    }
}

/// The stored status, with the last error attached because that is what explains it.
fn renew_hint(kind: CredentialKind) -> &'static str {
    match kind {
        CredentialKind::Managed => "run `quorgi auth login` for this account to renew",
        CredentialKind::Keychain => "run the owning tool's login to renew",
        _ => "reopen the tool that owns it to renew",
    }
}

fn status_check(stored: &StoredSnapshot, redactor: &Redactor) -> Check {
    let (status, error) = match stored {
        StoredSnapshot::Absent => {
            return Check::skip(
                "account.status",
                "no snapshot yet; no attempt has been stored",
            );
        }
        StoredSnapshot::Unreadable(detail) => {
            return Check::fail(
                "account.status",
                format!("the snapshot cannot be read ({detail})"),
            );
        }
        StoredSnapshot::Corrupt => {
            return Check::fail(
                "account.status",
                "the snapshot is not a record for this account",
            );
        }
        StoredSnapshot::Loaded(snapshot) => (
            snapshot.status,
            snapshot.error.as_ref().map(|error| error.message.clone()),
        ),
    };

    let detail = match error {
        Some(error) => format!("{}: {}", status.as_str(), redactor.redact(&error)),
        None => status.as_str().to_string(),
    };
    let verdict = match status {
        // `held` is the precondition doing its job: the detail line already says which
        // condition failed, so nothing here is a fault of the account.
        Status::Ok | Status::Held => Verdict::Ok,
        Status::Unauthenticated | Status::Misconfigured => Verdict::Fail,
        Status::RateLimited | Status::Unavailable => Verdict::Warn,
    };

    Check::new("account.status", verdict, detail)
}

/// When the numbers were last actually read, and whether that is old by the TTL.
fn last_success_check(
    stored: &StoredSnapshot,
    config: &Config,
    account: &Account,
    now: Timestamp,
) -> Check {
    let StoredSnapshot::Loaded(snapshot) = stored else {
        return Check::skip("account.last_success", "no snapshot to date");
    };

    let Some(observed) = snapshot.observed_at else {
        return Check::skip(
            "account.last_success",
            "never observed; no refresh has read numbers for this account",
        );
    };

    let age = now.as_second().saturating_sub(observed.as_second()).max(0) as u64;
    let ttl = providers::limits(
        account.provider.as_str(),
        config.providers.get(account.provider.as_str()),
    )
    .map(|policy| policy.ttl_secs);

    match ttl {
        Some(ttl) if age > ttl => Check::warn(
            "account.last_success",
            format!(
                "observed at {observed} ({} ago), older than the {} ttl",
                duration(age as i64),
                duration(ttl as i64)
            ),
        ),
        Some(ttl) => Check::ok(
            "account.last_success",
            format!(
                "observed at {observed} ({} ago, ttl {})",
                duration(age as i64),
                duration(ttl as i64)
            ),
        ),
        None => Check::ok(
            "account.last_success",
            format!("observed at {observed} ({} ago)", duration(age as i64)),
        ),
    }
}

/// Why the account is `unauthenticated`, in one of three sentences that differ
/// because the fix differs: read the credential, renew the token, or replace the key.
///
/// Only emitted when the stored status is `unauthenticated`; for any other status the
/// question has no subject and an extra `skip` row would be noise.
fn unauthenticated_reason(
    stored: &StoredSnapshot,
    account: &Account,
    secrets: &Path,
    read: &Result<StoredCredential, Failure>,
    token: Option<&str>,
    now: Timestamp,
    redactor: &Redactor,
) -> Option<String> {
    let StoredSnapshot::Loaded(snapshot) = stored else {
        return None;
    };
    if snapshot.status != Status::Unauthenticated {
        return None;
    }

    let error = snapshot
        .error
        .as_ref()
        .map(|error| redactor.redact(&error.message))
        .unwrap_or_else(|| "no detail was stored".to_string());

    if let Err(failure) = read {
        return Some(format!(
            "quorgi cannot read the credential ({}: {}), so no request can succeed until it is readable",
            source(account, secrets),
            redact(&failure.message)
        ));
    }

    let stated_expiry = read.as_ref().ok().and_then(|stored| stored.expires_at);
    if let Some(expiry) = stated_expiry.or_else(|| token.and_then(credential::expiry)) {
        if expiry.as_second() <= now.as_second() {
            return Some(format!(
                "the access token expired at {expiry}, and quorgi never refreshes tokens (ADR-0001): the provider was not asked and a new token is the fix"
            ));
        }
        return Some(format!(
            "the access token is valid until {expiry}, so the provider rejected it: {error}"
        ));
    }

    Some(format!(
        "the credential reads and carries no readable expiry, so the provider rejected it: {error}"
    ))
}

/// Base URL path endings that are a mount point rather than a mistake: the adapter
/// keeps such a prefix as given, or strips it before appending its endpoint path.
/// Every other path is a guess about where the site serves its API.
const GATEWAY_ROOTS: &[(&str, &[&str])] = &[
    ("codex", &["backend-api"]),
    ("opencode-go", &["v1", "zen/go"]),
];

/// The base URL, judged for the mistakes that are invisible in a config.
///
/// Emitted only when the account configures one: the check is about the value, and an
/// absent value is the adapter's own decision to make (NewAPI refuses it, every other
/// adapter has a default).
///
/// A path that names the provider's own endpoint is **not** a failure: adapters join
/// through one shared function that keeps the path once, so the value reaches the right
/// address — it is only redundant. A path that names something else may be a gateway
/// mount point (accepted) or a wrong guess about where the API lives (a warning).
fn base_url_check(account: &Account) -> Option<Check> {
    let base = account.option_text("base_url")?;

    if !(base.starts_with("https://") || base.starts_with("http://")) {
        return Some(Check::fail(
            "account.base_url",
            format!("{base} has no http:// or https:// scheme"),
        ));
    }

    let provider = account.provider.as_str();
    let trimmed = base.trim_end_matches('/');

    if let Some(path) = providers::endpoint_paths(provider)
        .iter()
        .find(|path| trimmed.ends_with(path.trim_end_matches('/')))
        .map(|path| path.trim_end_matches('/'))
    {
        return Some(Check::ok(
            "account.base_url",
            format!(
                "{base} already ends with {path}, which {provider} would add itself: the path is redundant and the adapter deduplicates it"
            ),
        ));
    }

    let Some(path) = url_path(&base) else {
        return Some(Check::ok(
            "account.base_url",
            format!("{base} carries no endpoint path"),
        ));
    };

    if gateway_root(provider, path) {
        return Some(Check::ok(
            "account.base_url",
            format!("{base} carries {path}, a gateway root {provider} keeps as given"),
        ));
    }

    Some(Check::warn(
        "account.base_url",
        format!(
            "{base} carries the path {path}, which is not an endpoint {provider} asks at: the site may answer 404, and the host alone is safer"
        ),
    ))
}

/// The path part of an http(s) URL, without its trailing slashes; `None` when the URL
/// names a bare host. The scheme and host are skipped without a URL parser: the only
/// distinction this needs is `https://site.example.com` versus `https://site.example.com/api`.
fn url_path(url: &str) -> Option<&str> {
    let after_scheme = url.split_once("://").map_or(url, |(_, rest)| rest);
    let (_, path) = after_scheme.split_once('/')?;
    let path = path.trim_end_matches('/');
    (!path.is_empty()).then_some(path)
}

/// Whether `path` is a mount point this provider's adapter keeps as given.
fn gateway_root(provider: &str, path: &str) -> bool {
    GATEWAY_ROOTS
        .iter()
        .find(|(id, _)| *id == provider)
        .is_some_and(|(_, roots)| {
            roots
                .iter()
                .any(|root| path == *root || path.ends_with(&format!("/{root}")))
        })
}

/// NewAPI's two configuration traps (C34): a credential aimed at the endpoint that
/// refuses it.
///
/// The mode is chosen by `options.mode`, with the pre-option rule as the fallback (a
/// user id means account mode, none means token mode). Resolution is delegated to
/// [`providers::newapi::Mode::resolve`], so this row cannot drift from what the adapter
/// does; an unreadable `mode` value is reported here as the failure the refresh would
/// hit. Two mismatches earn a sentence, because each one is a 401 that blames the
/// credential: an `sk-` key in account mode, and a credential that is not an `sk-` key
/// in token mode. Only NewAPI accounts get the row.
/// Which of Antigravity's two modes an account will run in, and whether it can.
///
/// The modes need different things. CLI mode asks the `agy` CLI, which owns its own
/// login, so no credential is needed and a binary has to exist. API mode asks the
/// service with the stored token, so an account with `kind = "none"` cannot work.
/// `options.mode` decides, exactly as it does for NewAPI: nothing reads the credential
/// to pick a transport, and an unknown spelling is named rather than defaulted.
///
/// The row leaves the binary's existence to the refresh. Doctor reads files and makes no
/// requests; whether `agy` answers is the live check's question, not this one's.
fn antigravity_mode_check(account: &Account) -> Option<Check> {
    const PROVIDER: &str = "antigravity";

    if account.provider.as_str() != PROVIDER {
        return None;
    }

    let configured = account.option_text("mode");
    let mode = match providers::antigravity::Mode::resolve(configured.as_deref()) {
        Ok(mode) => mode,
        Err(failure) => {
            return Some(Check::fail(
                "account.antigravity_mode",
                redact(&failure.message),
            ));
        }
    };

    let selector = match configured.as_deref() {
        Some(value) => format!("options.mode = \"{value}\""),
        None => "no options.mode, so CLI mode".to_string(),
    };

    Some(match mode {
        providers::antigravity::Mode::Cli => Check::ok(
            "account.antigravity_mode",
            format!("{selector}: asks the agy CLI, which owns the login"),
        ),
        providers::antigravity::Mode::Api => {
            if account.credential.kind == CredentialKind::None {
                Check::fail(
                    "account.antigravity_mode",
                    format!(
                        "{selector}, but the account names no credential; API mode needs credential = {{ kind = \"keychain\", name = \"gemini/antigravity\" }}, or remove options.mode"
                    ),
                )
            } else {
                Check::ok(
                    "account.antigravity_mode",
                    format!(
                        "{selector}: asks the service with the stored token; the service refuses a client that does not name itself the CLI, so CLI mode is the mode that answers until a licence exists"
                    ),
                )
            }
        }
    })
}

fn newapi_mode_check(
    account: &Account,
    token: Option<&str>,
    credential_id: Option<&str>,
) -> Option<Check> {
    const PROVIDER: &str = "newapi";

    if account.provider.as_str() != PROVIDER {
        return None;
    }

    let configured_mode = account.option_text("mode");
    let user_id = providers::newapi::user_id(account, credential_id);
    let resolved = providers::newapi::Mode::resolve(configured_mode.as_deref(), user_id.as_deref());
    let mode = match resolved {
        Ok(mode) => mode,
        Err(failure) => return Some(Check::fail("account.newapi_mode", redact(&failure.message))),
    };

    let Some(token) = token else {
        return Some(Check::skip(
            "account.newapi_mode",
            "no credential to judge; newapi needs an API key or an access token",
        ));
    };
    let api_key = token.trim().starts_with("sk-");
    // How the mode was chosen, in the words a person edits it by. The last arm is the
    // absent-mode, absent-id case, which can only resolve to token mode.
    let selector = match (configured_mode.as_deref(), user_id.as_deref()) {
        (Some(value), _) => format!("options.mode = \"{value}\""),
        (None, Some(id)) => format!("options.user_id = {id}"),
        (None, None) => "no user id".to_string(),
    };

    Some(match (api_key, mode) {
        (true, Mode::Account) => Check::warn(
            "account.newapi_mode",
            format!(
                "the credential is an sk- API key, but {selector} selects account mode; sk- keys only work in token mode, so {}",
                if configured_mode.is_some() {
                    "set options.mode = \"token\""
                } else {
                    "remove options.user_id"
                }
            ),
        ),
        (true, Mode::Token) => Check::ok(
            "account.newapi_mode",
            format!("an sk- API key in token mode ({selector}), which is where sk- keys work"),
        ),
        (false, Mode::Account) => Check::ok(
            "account.newapi_mode",
            format!("account mode ({selector}), for an account access token"),
        ),
        (false, Mode::Token) => Check::warn(
            "account.newapi_mode",
            format!(
                "this credential does not look like an sk- API key, but {selector} selects token mode, which only accepts one at /api/usage/token/; set options.mode = \"account\" to read the account's balance"
            ),
        ),
    })
}

/// NewAPI's split runs deeper than the endpoint choice: the balance is not obtainable
/// from an API key at all.
///
/// A site hands out two credentials that are two balances, not two spellings of one: an
/// access token reads the money the account holds, and an API key reads the quota the
/// account allocated to that key. Both are supported (`options.mode`), and a person
/// configures the one they want to watch.
///
/// Every account endpoint (`/api/user/self`, `/api/user/dashboard`, `/api/data/self`,
/// `/api/token/`, `/api/log/self`, `/api/user/aff`, `/api/user/topup/self`) answers an
/// `sk-` key with `401 Unauthorized, invalid access token`, and nothing on the site
/// exchanges one credential for the other. So the one thing an `sk-` key cannot do is
/// read the account balance, which is exactly what a key without a quota of its own
/// spends. The row says so once, because the fix is one copy from the site's settings
/// page and no amount of retrying will produce it.
fn newapi_unlimited_check(
    account: &Account,
    credential_id: Option<&str>,
    stored: &StoredSnapshot,
) -> Option<Check> {
    const PROVIDER: &str = "newapi";

    if account.provider.as_str() != PROVIDER {
        return None;
    }

    let user_id = providers::newapi::user_id(account, credential_id);
    let mode = Mode::resolve(account.option_text("mode").as_deref(), user_id.as_deref()).ok()?;
    if mode != Mode::Token {
        return None;
    }

    let StoredSnapshot::Loaded(snapshot) = stored else {
        return None;
    };
    if !snapshot.unlimited {
        return None;
    }

    Some(Check::warn(
        "account.newapi_balance",
        "this key has no quota of its own, so it spends the account's balance; that balance needs a system access token copied from the site's settings, which an sk- key cannot obtain — set options.mode = \"account\" and use that token",
    ))
}

/// The effective TTL and interval, and whether each came from the config.
fn policy_check(config: &Config, account: &Account) -> Check {
    let overrides = config.providers.get(account.provider.as_str());
    let Some(policy) = providers::limits(account.provider.as_str(), overrides) else {
        return Check::skip(
            "account.policy",
            format!(
                "no adapter for provider \"{}\" in this build",
                account.provider
            ),
        );
    };

    let origin = |from_config: bool| if from_config { "config" } else { "default" };
    let ttl_from_config = overrides.is_some_and(|config| config.ttl_secs.is_some());
    let interval_from_config = overrides.is_some_and(|config| config.min_interval_secs.is_some());

    Check::ok(
        "account.policy",
        format!(
            "ttl {} ({}), min interval {} ({})",
            duration(policy.ttl_secs as i64),
            origin(ttl_from_config),
            duration(policy.min_interval_secs as i64),
            origin(interval_from_config)
        ),
    )
}

/// Whether a failure still holds the account back, and until when.
fn backoff_check(stored: &StoredState, account: &Account) -> Check {
    let coordination = match stored {
        StoredState::Loaded(state) => state,
        StoredState::Absent => return Check::ok("account.backoff", "no attempt recorded"),
        StoredState::Unreadable(detail) => {
            return Check::skip(
                "account.backoff",
                format!("the state file cannot be read ({detail}), so backoff is unknown"),
            );
        }
        StoredState::Corrupt => {
            return Check::skip(
                "account.backoff",
                "the state file is not valid, so backoff is unknown",
            );
        }
    };

    let Some(state) = coordination.get(&account.id) else {
        return Check::ok("account.backoff", "no attempt recorded");
    };

    if state.backoff_level == 0 {
        return Check::ok(
            "account.backoff",
            "no backoff; the last attempt did not fail",
        );
    }

    match state.next_attempt_at() {
        Some(next) => Check::warn(
            "account.backoff",
            format!(
                "{} consecutive failure(s); the next implicit attempt waits until {next}",
                state.backoff_level
            ),
        ),
        None => Check::warn(
            "account.backoff",
            format!(
                "{} consecutive failure(s), but the failure time is missing from the state file; no wait is scheduled",
                state.backoff_level
            ),
        ),
    }
}

// --- Output -------------------------------------------------------------------

/// Every row in one list, in the order the human shape reads.
///
/// Per-account details gain their account id here: the envelope is a flat list with no
/// account field, and "the credential is readable" without a subject is not a diagnosis.
fn flatten(files: &[Check], config_checks: &[Check], blocks: &[Block], network: &Check) -> Report {
    let mut report = Report::default();
    for check in files.iter().chain(config_checks) {
        report.push(check.clone());
    }
    for block in blocks {
        for check in &block.checks {
            report.push(Check::new(
                check.id(),
                check.verdict(),
                format!("{}: {}", block.id, check.detail()),
            ));
        }
    }

    report.push(network.clone());
    report
}

/// The check that answers "did this command contact anything?".
///
/// It is a check rather than a sentence in the summary so `--json` carries it too: a
/// caller must be able to tell a fresh diagnosis from one that went to the network,
/// and it must learn where the live check lives (`accounts test <id>`).
fn network_check() -> Check {
    Check::ok(
        "network.none",
        "no request was made; doctor reads files only — run `quorgi accounts test <id>` for a live check",
    )
}

fn print_text(
    files: &[Check],
    config_checks: &[Check],
    blocks: &[Block],
    network: &Check,
    report: &Report,
) {
    println!(
        "quorgi doctor: reads configuration, credentials, snapshots and state; makes no network requests"
    );
    println!();

    section("files", files);
    section("config", config_checks);

    for block in blocks {
        println!();
        let label = if block.label == block.id {
            String::new()
        } else {
            format!(" \"{}\"", block.label)
        };
        let state = if block.enabled { "" } else { ", disabled" };
        println!("{}{label}  ({}{state})", block.id, block.provider);
        for check in &block.checks {
            row(check);
        }
    }

    println!();
    section("network", std::slice::from_ref(network));

    let (failures, warnings) = report.counts();
    match (failures, warnings) {
        (0, 0) => println!("all checks passed."),
        (0, warnings) => println!("{}, no problems.", count(warnings, "warning")),
        (failures, 0) => println!("{}.", count(failures, "problem")),
        (failures, warnings) => println!(
            "{}, {}.",
            count(failures, "problem"),
            count(warnings, "warning")
        ),
    }
}

fn section(title: &str, checks: &[Check]) {
    println!("{title}");
    for check in checks {
        row(check);
    }
    println!();
}

/// One row: verdict, stable id, then the sentence. The verdict is first so problems
/// stand out to a reader scanning the column.
fn row(check: &Check) {
    println!(
        "  {:<5} {:<30} {}",
        check.verdict().as_str(),
        check.id(),
        check.detail()
    );
}

/// A count with its noun, singular where it matters: `1 account`, `2 accounts`.
fn count(number: usize, noun: &str) -> String {
    if number == 1 {
        format!("1 {noun}")
    } else {
        format!("{number} {noun}s")
    }
}

/// Whole units, largest pair only: `3d4h`, `2h5m`, `12m`, `42s`.
fn duration(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    let (hours, rest) = (rest / 3_600, rest % 3_600);
    let (minutes, secs) = (rest / 60, rest % 60);

    if days > 0 {
        format!("{days}d{hours}h")
    } else if hours > 0 {
        format!("{hours}h{minutes}m")
    } else if minutes > 0 && secs > 0 {
        format!("{minutes}m{secs}s")
    } else if minutes > 0 {
        format!("{minutes}m")
    } else {
        format!("{secs}s")
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("error: {message}\n{USAGE}");
    ExitCode::from(2)
}
