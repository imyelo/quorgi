//! `quorgi` — a local-first observer for AI subscription quotas.
//!
//! `refresh` fetches one account (or all enabled accounts), normalises the answer
//! and writes a snapshot. `get` refreshes by default and reads the same snapshots,
//! while `get --cached-only` never opens a socket. On a terminal, `get` and
//! `refresh` stream the ledger: the cached frame first, a redraw each time an
//! account lands, one final frame; on a pipe they keep the byte-stable text.
//! `tabbar` prints one line from the snapshots and starts a detached refresh for
//! accounts whose data is stale — that is the only query it ever makes, and
//! `[tabbar] trigger_refresh = false` removes it.
//! `pane` draws the same snapshots in a terminal, asks for one refresh behind the
//! first frame, and falls back to `get`'s text when its stdout is not a terminal.
//! `open` asks Herdr for the popup height the stored data needs.
//!
//! The first two commands go through the coordinator, which owns the per-account
//! lock, the minimum interval and the failure backoff. One command invocation is a
//! sequence of independent per-account decisions: one account's lock or backoff never
//! delays another's output.
//!
//! `doctor` is the exception: it diagnoses the same files without opening a socket,
//! and `setup` installs the tab bar and the popup plugin into Herdr.
//!
//! `auth login` is the only command that obtains a credential instead of reading one:
//! it runs the provider's device flow and writes a managed credential (ADR-0006).

mod accounts;
mod auth;
mod doctor;
mod ledger;
mod pane;
mod startup;

use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use jiff::Timestamp;
use ratatui::text::Line;

use quorgi_core::clock::SystemClock;
use quorgi_core::config::{self, Config, DisplayConfig};
use quorgi_core::coordinator::{Coordinator, Outcome, RefreshPolicy, Trigger};
use quorgi_core::credential;
use quorgi_core::domain::{Account, ErrorInfo, Failure, Observation, Snapshot, Status};
use quorgi_core::envelope;
use quorgi_core::lock::AccountLock;
use quorgi_core::paths::Paths;
use quorgi_core::plugin;
use quorgi_core::redact::redact;
use quorgi_core::setup;
use quorgi_core::state::StateStore;
use quorgi_core::store::SnapshotStore;
use quorgi_core::tabbar;
use quorgi_core::trigger;
use quorgi_providers::http::{HttpClient, ReqwestClient};
use quorgi_providers::{FetchContext, PROVIDER_IDS, fetch, short as provider_short};

use crate::startup::StartupProblem;

const USAGE: &str = "usage: quorgi get [<account>] [--cached-only] [--verbose] [--json]\n       quorgi refresh [<account>] [--verbose] [--json]\n       quorgi pane\n       quorgi open\n       quorgi tabbar\n       quorgi accounts list [--json]\n       quorgi accounts add --id <id> --provider <provider> [flags]\n       quorgi accounts discover [--json]\n       quorgi auth login <account> [--timeout <seconds>]\n       quorgi setup [--apply] [--config <path>] [--plugin-dir <path>]\n       quorgi doctor [--json]";

fn main() -> ExitCode {
    let mut arguments = std::env::args().skip(1);
    let Some(command) = arguments.next() else {
        return usage_error("missing command");
    };

    match command.as_str() {
        "get" => get(arguments),
        "refresh" => refresh(arguments),
        "pane" => {
            if let Some(argument) = arguments.next() {
                return usage_error(&format!("pane takes no arguments (got \"{argument}\")"));
            }
            pane::run(environment)
        }
        "open" => open(arguments),
        "tabbar" => tabbar(arguments),
        "accounts" => accounts::run(arguments),
        "auth" => auth::run(arguments),
        "setup" => setup(arguments),
        "doctor" => doctor::run(arguments),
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
    /// Whether the config file was there. A missing file is not an error — a fresh
    /// install has none — but a surface showing nothing has to be able to say which
    /// case it is in, and a default `Config` alone cannot.
    config_present: bool,
    /// Where the config file would be: a command that found none names it in a hint.
    config_path: PathBuf,
    store: SnapshotStore,
    state: StateStore,
    locks: PathBuf,
    /// Where `kind = "secret"` accounts are resolved from. Never created here.
    secrets: PathBuf,
}

/// Everything one account contributes to the printed output.
///
/// The label and the TTL travel with the snapshot, so the printer does not need two
/// parallel maps keyed by account id.
#[derive(Clone)]
struct Report {
    snapshot: Snapshot,
    label: String,
    ttl_secs: u64,
}

fn get(arguments: impl Iterator<Item = String>) -> ExitCode {
    let parsed = match parse(arguments, true) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let environment = match environment() {
        Ok(environment) => environment,
        Err(problem) => return fail_problem(&problem),
    };
    let config = &environment.config;
    hint_missing_config(&environment);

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
    let live: Option<&dyn HttpClient> = client.as_ref().map(|client| client as &dyn HttpClient);

    // A terminal watching a live refresh gets the streamed frames: the cache first,
    // a redraw per account, one final frame. A pipe, `--json` and a cached read all
    // keep the one print they always had.
    if !parsed.json
        && !parsed.cached_only
        && let (Some(width), Some(client)) = (stream_target(), live)
    {
        return match stream(
            &environment,
            &parsed,
            config,
            accounts,
            client,
            Trigger::Implicit,
            width,
        ) {
            Ok(_) => ExitCode::SUCCESS,
            Err(code) => code,
        };
    }

    let (reports, _) = match gather(
        &environment,
        &parsed,
        config,
        accounts,
        live,
        Trigger::Implicit,
    ) {
        Ok(result) => result,
        Err(code) => return code,
    };

    print(&reports, parsed.json, &config.display);
    ExitCode::SUCCESS
}

fn refresh(arguments: impl Iterator<Item = String>) -> ExitCode {
    let parsed = match parse(arguments, false) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let environment = match environment() {
        Ok(environment) => environment,
        Err(problem) => return fail_problem(&problem),
    };
    let config = &environment.config;
    hint_missing_config(&environment);

    let accounts = match selected(config, parsed.account.as_deref()) {
        Ok(accounts) => accounts,
        Err(code) => return code,
    };

    let client = match ReqwestClient::new() {
        Ok(client) => client,
        Err(error) => return fail(&format!("cannot prepare the HTTP client: {error}")),
    };

    // The streamed frames carry the same failure flag the one-shot print does.
    if !parsed.json
        && let Some(width) = stream_target()
    {
        let (_, failed) = match stream(
            &environment,
            &parsed,
            config,
            accounts,
            &client,
            Trigger::Explicit,
            width,
        ) {
            Ok(result) => result,
            Err(code) => return code,
        };

        return if failed {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        };
    }

    let (reports, failed) = match gather(
        &environment,
        &parsed,
        config,
        accounts,
        Some(&client),
        Trigger::Explicit,
    ) {
        Ok(result) => result,
        Err(code) => return code,
    };

    print(&reports, parsed.json, &config.display);

    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

/// `quorgi open`: ask Herdr for a popup sized for the accounts on disk.
///
/// Herdr fixes a popup's size when it opens it and offers no resize afterwards, so the
/// size is decided here, before the pane process exists. An explicit `[pane] height`
/// wins: it is the person's own choice. Otherwise the height is measured from the same
/// snapshots the pane will draw; a configuration that cannot load keeps the manifest's
/// default, because the popup is where the reason has to be readable.
fn open(arguments: impl Iterator<Item = String>) -> ExitCode {
    if let Some(argument) = arguments.into_iter().next() {
        return usage_error(&format!("open takes no arguments (got \"{argument}\")"));
    }

    let (width, height) = match environment() {
        Ok(environment) => {
            let pane = &environment.config.pane;
            let height = match pane.height {
                // The person asked for a height; spend it as written.
                Some(_) => plugin::height_label(pane),
                None => pane::popup_height(&environment).map_or_else(
                    || plugin::DEFAULT_HEIGHT.to_string(),
                    |rows| rows.to_string(),
                ),
            };
            // The width is passed from the same config the measurement read, so the
            // frame the pane draws is the frame that was measured even when the
            // manifest has not been regenerated since a width change.
            (plugin::width_label(pane), height)
        }
        Err(_) => (
            plugin::DEFAULT_WIDTH.to_string(),
            plugin::DEFAULT_HEIGHT.to_string(),
        ),
    };

    open_at(&width, &height)
}

/// The argv that opens the popup at `width` × `height` cells: Herdr 0.9.5's documented
/// `plugin pane open` surface.
fn open_arguments<'a>(width: &'a str, height: &'a str) -> Vec<&'a str> {
    vec![
        "plugin",
        "pane",
        "open",
        "--plugin",
        plugin::ID,
        "--entrypoint",
        plugin::PANE_ID,
        "--placement",
        "popup",
        "--width",
        width,
        "--height",
        height,
    ]
}

/// Hands the size to Herdr. `--height` also takes a percentage, but the measured path
/// always passes cells, because the measurement is in rows.
fn open_at(width: &str, height: &str) -> ExitCode {
    let program = herdr_program();
    let output = std::process::Command::new(&program)
        .args(open_arguments(width, height))
        .output();

    match output {
        Ok(output) if output.status.success() => ExitCode::SUCCESS,
        Ok(output) => {
            eprintln!("error: {}", redact(&herdr_error(&output, &program)));
            ExitCode::from(2)
        }
        Err(error) => fail(&format!(
            "cannot run {}: {error}",
            program.to_string_lossy()
        )),
    }
}

/// The one-line tab bar: stored snapshots, formatted, in one fixed width.
///
/// The line itself never waits for the network. It is read from the snapshots on
/// disk, and when one of those is stale — or was never taken — a detached child is
/// left behind to refresh it while this command returns the stored value. That is
/// the only implicit query in the product (C1); `trigger_refresh = false` turns it
/// off and makes the command a pure read again.
///
/// Every state — no config, no accounts, no snapshot, every account failed, every
/// account stale, the config unreadable, a panic — is a successful run with one line
/// on stdout, because a line is the whole surface: Herdr splices stdout into a tab
/// slot and shows nothing else, so an exit code or a stderr message is a blank tab.
/// The exit is 0 whenever a line was printed; only a bad invocation (an argument this
/// command does not take) fails, and it fails before a slot exists to blank.
///
/// Starting the refresh is best effort too: a child that cannot be spawned costs one
/// old line, never an error.
fn tabbar(arguments: impl Iterator<Item = String>) -> ExitCode {
    if let Some(argument) = arguments.into_iter().next() {
        return usage_error(&format!("tabbar takes no arguments (got \"{argument}\")"));
    }

    // A panic anywhere below would leave the slot blank and, worse, look like a tab
    // bar the person's config turned off. The hook still prints the panic to stderr,
    // where Herdr keeps a log; this line is what the person sees.
    let line = std::panic::catch_unwind(tabbar_line)
        .unwrap_or_else(|_| "quorgi: internal error · doctor".to_string());

    if !line.is_empty() {
        println!("{line}");
    }

    ExitCode::SUCCESS
}

/// The line one run of the tab bar prints, or an empty string when the configuration
/// asks for no line at all.
///
/// Every branch that cannot render an account still names the state, because silence is
/// indistinguishable from a broken surface: a missing config, no enabled account, and
/// accounts nobody has observed yet each get their own sentence.
fn tabbar_line() -> String {
    let environment = match environment() {
        Ok(environment) => environment,
        Err(problem) => {
            // The detail has nowhere else to go: the tab slot takes one line, so the
            // full message goes to Herdr's log.
            for line in problem.lines() {
                eprintln!("{}", redact(&line));
            }
            return tabbar::notice(&problem.line(), &Default::default());
        }
    };
    let config = &environment.config;

    // A budget of zero, or a request for no accounts, is the configuration asking for
    // silence — an honour a fallback line would break.
    if config.tabbar.budget_cells == 0 || config.tabbar.max_accounts == 0 {
        return String::new();
    }

    if !environment.config_present {
        // The path is left out on purpose: it is long enough to push the fix off a tab
        // slot, and `doctor` and the pane both name it.
        return tabbar::notice(
            &StartupProblem::no_config(&environment.config_path).line(),
            &config.tabbar,
        );
    }

    let accounts = tabbar_accounts(config);

    if accounts.is_empty() {
        return tabbar::notice(
            &StartupProblem::no_accounts(&environment.config_path).line(),
            &config.tabbar,
        );
    }

    // One read per account, and nothing else: a snapshot that is not there stays
    // absent, so the renderer can skip the account instead of inventing a value.
    let snapshots = snapshots_for(&environment.store, &accounts);
    let entries = entries(config, &accounts, &snapshots);

    // One clock reading for the line and for the refresh decision, so the mark and
    // the spawn cannot disagree about whether the data is stale.
    let now = Timestamp::now();
    let line = tabbar::render(&entries, &config.tabbar, now);

    // After the line, never before it: whatever a child writes to disk from here on
    // cannot reach the bytes this command has already produced. Only the accounts the
    // line can show are candidates: `[tabbar] accounts` picks the subset, and the
    // renderer stops after `max_accounts`, so an account the tab bar is configured not
    // to show — or one behind that limit — must not cost a request (C1).
    //
    // `snapshots` still holds one entry per candidate, never-observed included: an
    // account without a snapshot renders nothing today, and the refresh is exactly
    // what lets it appear tomorrow.
    if config.tabbar.trigger_refresh {
        let displayed = accounts.len().min(config.tabbar.max_accounts);
        refresh_in_background(
            &environment,
            config,
            &accounts[..displayed],
            &snapshots[..displayed],
            now,
        );
    }

    if line.is_empty() {
        return tabbar::notice("quorgi: no data yet", &config.tabbar);
    }

    line
}

/// The accounts the tab bar shows: `[tabbar] accounts` when set, else every enabled
/// account in declaration order. Disabled accounts are never shown.
fn tabbar_accounts(config: &Config) -> Vec<&Account> {
    match &config.tabbar.accounts {
        Some(ids) => ids
            .iter()
            .filter_map(|id| {
                config
                    .accounts
                    .iter()
                    .find(|account| account.id.as_str() == id)
            })
            .filter(|account| account.enabled)
            .collect(),
        None => config
            .accounts
            .iter()
            .filter(|account| account.enabled)
            .collect(),
    }
}

/// One stored snapshot per account, in the accounts' order, absent included.
fn snapshots_for(store: &SnapshotStore, accounts: &[&Account]) -> Vec<Option<Snapshot>> {
    accounts
        .iter()
        .map(|account| store.load(&account.id))
        .collect()
}

/// The tab-bar entries for one account list, with the TTL each account is judged by.
fn entries<'a>(
    config: &Config,
    accounts: &[&'a Account],
    snapshots: &'a [Option<Snapshot>],
) -> Vec<tabbar::Entry<'a>> {
    accounts
        .iter()
        .zip(snapshots)
        .map(|(account, snapshot)| tabbar::Entry {
            id: account.id.as_str(),
            label: &account.label,
            provider: account.provider.as_str(),
            short: provider_short(account.provider.as_str()),
            snapshot: snapshot.as_ref(),
            ttl_secs: policy(config, account).map(|policy| policy.ttl_secs),
        })
        .collect()
}

/// Installs the tab bar command and the popup plugin into Herdr.
///
/// Without `--apply` this is a dry run: it prints the target, the resolved binary,
/// both config entries, the complete plugin manifest, the link command and a preview
/// rendered by the tab bar itself, and touches nothing. With `--apply` it backs each
/// file up, writes the tab bar entry in place, writes the keybinding — rewriting the
/// key of an existing `quorgi.open` entry rather than appending a second one — writes
/// the manifest atomically, and asks Herdr to link the plugin.
///
/// The reload runs only after `config.toml` changed: a run that changes nothing is
/// finished. When it fails its stderr is reported and the exit code is non-zero, but
/// the file stays written — a server that is not running must not undo a correct
/// config. Herdr does not hot-reload plugin manifests, so the reload is for the
/// keybinding only, and the output says so.
fn setup(arguments: impl Iterator<Item = String>) -> ExitCode {
    let parsed = match parse_setup(arguments) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    // The entry names this binary by absolute path on purpose: Herdr runs custom
    // commands with a minimal environment, so PATH cannot be trusted to find quorgi.
    let binary = match std::env::current_exe() {
        Ok(binary) => binary,
        Err(error) => return fail(&format!("cannot resolve the quorgi binary: {error}")),
    };
    let command = format!("{} tabbar", binary.display());

    let target = match herdr_target(parsed.config) {
        Ok(target) => target,
        Err(code) => return code,
    };
    let plugin_dir = parsed
        .plugin_dir
        .unwrap_or_else(|| Paths::from_env().config_dir().join(plugin::DIRECTORY));
    let manifest_path = plugin_dir.join(plugin::MANIFEST_FILE);
    let pane = pane_config();
    let key = plugin::binding_key(&pane).to_string();
    let manifest = plugin::manifest(&binary, &pane);

    let existing = match std::fs::read_to_string(&target) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return fail(&format!("cannot read {}: {error}", target.display())),
    };

    let tabbar_plan = match setup::plan(&existing, &command, &target) {
        Ok(plan) => plan,
        Err(error) => return fail(&error.to_string()),
    };
    // The keybinding is planned on the tab bar's output, so one write carries both
    // edits and the file is never left with only half the installation.
    let keybinding_plan = match setup::plan_keybinding(&tabbar_plan.text, &key, &target) {
        Ok(plan) => plan,
        Err(error) => return fail(&error.to_string()),
    };
    let config_changed = tabbar_plan.changed || keybinding_plan.changed;

    let installation = Installation {
        target: &target,
        binary: &binary,
        tabbar: &tabbar_plan,
        keybinding: &keybinding_plan,
        manifest_path: &manifest_path,
        manifest: &manifest,
        pane: &pane,
        preview: preview(),
    };
    print_plan(&installation);

    if !parsed.apply {
        return ExitCode::SUCCESS;
    }

    if config_changed {
        match setup::apply(&target, &keybinding_plan.text, Timestamp::now()) {
            Ok(backup) => {
                println!("wrote: {}", target.display());
                if let Some(backup) = backup {
                    println!("backup: {}", backup.display());
                }
            }
            Err(error) => return fail(&format!("cannot write {}: {error}", target.display())),
        }
    } else {
        println!("unchanged: {}", target.display());
    }

    let manifest_changed = match std::fs::read_to_string(&manifest_path) {
        Ok(written) => written != manifest,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(error) => {
            return fail(&format!("cannot read {}: {error}", manifest_path.display()));
        }
    };
    if manifest_changed {
        match setup::apply(&manifest_path, &manifest, Timestamp::now()) {
            Ok(backup) => {
                println!("wrote manifest: {}", manifest_path.display());
                if let Some(backup) = backup {
                    println!("backup manifest: {}", backup.display());
                }
            }
            Err(error) => {
                return fail(&format!(
                    "cannot write {}: {error}",
                    manifest_path.display()
                ));
            }
        }
    } else {
        println!("manifest unchanged: {}", manifest_path.display());
    }

    let program = herdr_program();
    match ensure_linked(&program, &plugin_dir, &manifest_path) {
        Ok(LinkOutcome::Linked) => println!("linked: {}", plugin_dir.display()),
        Ok(LinkOutcome::Already) => println!("already linked: {}", plugin_dir.display()),
        Ok(LinkOutcome::Moved(previous)) => println!(
            "relinked: {} (was {})",
            plugin_dir.display(),
            previous.display()
        ),
        Err(message) => {
            // The config is already written and valid, so a reload here keeps the
            // keybinding live: a rerun will see the file unchanged and would
            // otherwise never ask Herdr to read it. The link is still the failure
            // being reported, so a reload problem must not replace that message.
            if config_changed {
                let _ = reload();
            }
            return fail(&format!(
                "the manifest was written to {}, but Herdr did not link it: {message}",
                manifest_path.display()
            ));
        }
    }

    if !config_changed {
        println!("no reload: Herdr's config.toml is unchanged");
        if manifest_changed {
            report_manifest_reload();
        }
        return ExitCode::SUCCESS;
    }

    match reload() {
        Ok(()) => {
            println!(
                "reloaded: Herdr's config.toml (the keybinding; manifests are not hot-reloaded)"
            );
            if manifest_changed {
                report_manifest_reload();
            }
            ExitCode::SUCCESS
        }
        // C22 keeps 1 for "an account failed". Setup refreshes no account, so a
        // reload that did not happen is a hard error like an unreadable config.
        Err(message) => fail(&format!(
            "config written, but Herdr did not reload it: {message}"
        )),
    }
}

/// One sentence for a manifest a running server has not read.
fn report_manifest_reload() {
    println!(
        "note: restart the Herdr server to load the manifest; link and `server reload-config` do not re-read it"
    );
}

#[derive(Debug, Default)]
struct SetupArgs {
    apply: bool,
    config: Option<PathBuf>,
    plugin_dir: Option<PathBuf>,
}

fn parse_setup(arguments: impl Iterator<Item = String>) -> Result<SetupArgs, ExitCode> {
    let mut arguments = arguments;
    let mut parsed = SetupArgs::default();

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--apply" => parsed.apply = true,
            "--config" => match arguments.next() {
                Some(path) => parsed.config = Some(PathBuf::from(path)),
                None => return Err(usage_error("--config needs a path")),
            },
            "--plugin-dir" => match arguments.next() {
                Some(path) => parsed.plugin_dir = Some(PathBuf::from(path)),
                None => return Err(usage_error("--plugin-dir needs a path")),
            },
            flag if flag.starts_with("--config=") && flag.len() > "--config=".len() => {
                parsed.config = Some(PathBuf::from(&flag["--config=".len()..]));
            }
            flag if flag.starts_with("--plugin-dir=") && flag.len() > "--plugin-dir=".len() => {
                parsed.plugin_dir = Some(PathBuf::from(&flag["--plugin-dir=".len()..]));
            }
            flag if flag.starts_with('-') => {
                return Err(usage_error(&format!("unknown option \"{flag}\"")));
            }
            other => {
                return Err(usage_error(&format!(
                    "setup takes no arguments (got \"{other}\")"
                )));
            }
        }
    }

    Ok(parsed)
}

/// The Herdr config this run edits: `--config`, then Herdr's own override, then XDG.
///
/// Herdr calls the override `HERDR_CONFIG_PATH` (there is no `HERDR_CONFIG`); without
/// it the server reads `$XDG_CONFIG_HOME/herdr/config.toml`, falling back to
/// `~/.config/herdr/config.toml`.
fn herdr_target(explicit: Option<PathBuf>) -> Result<PathBuf, ExitCode> {
    herdr_config_path(explicit).map_err(|message| fail(&message))
}

/// The same resolution as [`herdr_target`], with a message instead of an exit code,
/// so `doctor` can report a missing path as a check rather than a usage error.
pub(crate) fn herdr_config_path(explicit: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        return Ok(path);
    }
    if let Some(path) = non_empty_var("HERDR_CONFIG_PATH") {
        return Ok(PathBuf::from(path));
    }
    if let Some(root) = non_empty_var("XDG_CONFIG_HOME") {
        return Ok(PathBuf::from(root).join("herdr").join("config.toml"));
    }
    match non_empty_var("HOME") {
        Some(home) => Ok(PathBuf::from(home)
            .join(".config")
            .join("herdr")
            .join("config.toml")),
        None => Err("cannot locate the Herdr config; pass --config <path>".to_string()),
    }
}

fn non_empty_var(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|value| !value.is_empty())
}

/// The popup size and key from quorgi's own config. A config this build cannot read
/// only costs the overrides: the manifest and the keybinding still get the defaults.
fn pane_config() -> config::PaneConfig {
    let paths = Paths::from_env();
    match config::load(&paths.config_file(), PROVIDER_IDS) {
        Ok(Some(config)) => config.pane,
        Ok(None) => config::PaneConfig::default(),
        Err(error) => {
            eprintln!("hint: the popup size and key fall back to the defaults: {error}");
            config::PaneConfig::default()
        }
    }
}

/// Everything one dry run prints, gathered so the printer has one input.
struct Installation<'a> {
    target: &'a Path,
    binary: &'a Path,
    tabbar: &'a setup::Plan,
    keybinding: &'a setup::Plan,
    manifest_path: &'a Path,
    manifest: &'a str,
    pane: &'a config::PaneConfig,
    preview: Preview,
}

fn print_plan(installation: &Installation<'_>) {
    println!("target: {}", installation.target.display());
    println!("binary: {}", installation.binary.display());
    println!("entry:");
    for line in installation.tabbar.snippet.lines() {
        println!("  {line}");
    }
    println!("keybinding:");
    for line in installation.keybinding.snippet.lines() {
        println!("  {line}");
    }
    println!(
        "pane: {} x {}",
        plugin::width_label(installation.pane),
        plugin::height_label(installation.pane)
    );
    println!("manifest: {}", installation.manifest_path.display());
    print!("{}", installation.manifest);
    println!();
    println!(
        "link: {} plugin link {} --enabled (skipped when Herdr already lists it)",
        herdr_program().to_string_lossy(),
        installation
            .manifest_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .display()
    );
    println!(
        "open: press {} in Herdr, or run `{} open`",
        plugin::binding_key(installation.pane),
        installation.binary.display()
    );

    println!("accounts:");
    if installation.preview.accounts.is_empty() {
        println!("  (none)");
    }
    for account in &installation.preview.accounts {
        println!(
            "  {}  {}  {}  {}",
            account.id,
            account.label,
            account.provider,
            if account.has_snapshot {
                "snapshot"
            } else {
                "no snapshot"
            }
        );
    }
    println!(
        "preview: {}",
        if installation.preview.line.is_empty() {
            "(empty)"
        } else {
            installation.preview.line.as_str()
        }
    );
    println!(
        "width: {} columns",
        tabbar::display_width(&installation.preview.line)
    );
}

/// What the dry run can say about the quorgi side of setup: the accounts the tab bar
/// draws from, and the exact line they produce on disk right now.
#[derive(Debug, Default)]
struct Preview {
    line: String,
    accounts: Vec<PreviewAccount>,
}

#[derive(Debug)]
struct PreviewAccount {
    id: String,
    label: String,
    provider: String,
    has_snapshot: bool,
}

/// The line Herdr would show, rendered from the snapshots on disk, and the accounts
/// behind it (PRD §5.4 step 4: list, preview, width).
///
/// Unlike `tabbar`, this never starts a refresh: a preview must not trigger the
/// implicit query (C1). A quorgi config this build cannot read leaves the preview
/// empty and says why on stderr; it does not stop the Herdr entry from being written.
fn preview() -> Preview {
    let paths = Paths::from_env();
    let config = match config::load(&paths.config_file(), PROVIDER_IDS) {
        Ok(Some(config)) => config,
        Ok(None) => return Preview::default(),
        Err(error) => {
            eprintln!("hint: preview unavailable: {error}");
            return Preview::default();
        }
    };

    let store = SnapshotStore::new(paths.snapshots_dir());
    let accounts = tabbar_accounts(&config);
    let snapshots = snapshots_for(&store, &accounts);
    let entries = entries(&config, &accounts, &snapshots);

    Preview {
        line: tabbar::render(&entries, &config.tabbar, Timestamp::now()),
        accounts: accounts
            .iter()
            .zip(&snapshots)
            .map(|(account, snapshot)| PreviewAccount {
                id: account.id.as_str().to_string(),
                label: account.label.clone(),
                provider: account.provider.as_str().to_string(),
                has_snapshot: snapshot.is_some(),
            })
            .collect(),
    }
}

/// What Herdr's registry said about this plugin directory.
#[derive(Debug)]
enum LinkOutcome {
    /// The registry already names this manifest: nothing was run.
    Already,
    /// The plugin was not in the registry.
    Linked,
    /// The plugin id was registered from another directory and now points here.
    Moved(PathBuf),
}

/// Links `directory` unless `herdr plugin list --json` already names `manifest`.
///
/// A repeat `plugin link` is what the list is for: the registry is keyed by plugin
/// id, so the check is what keeps a second `setup --apply` from doing anything at
/// all. Any complaint from Herdr is returned verbatim, JSON error included.
fn ensure_linked(
    program: &OsStr,
    directory: &Path,
    manifest: &Path,
) -> Result<LinkOutcome, String> {
    let list = run_herdr(program, &["plugin", "list", "--json"])?;
    let listed: serde_json::Value = serde_json::from_str(list.trim()).map_err(|error| {
        format!(
            "`plugin list --json` did not print JSON ({error}); nothing to compare the manifest with"
        )
    })?;

    let outcome = match plugin_entry(&listed, plugin::ID) {
        Some(entry) => match entry
            .get("manifest_path")
            .and_then(serde_json::Value::as_str)
        {
            Some(path) if same_path(Path::new(path), manifest) => return Ok(LinkOutcome::Already),
            Some(path) => LinkOutcome::Moved(PathBuf::from(path)),
            None => return Ok(LinkOutcome::Already),
        },
        None if manifest_listed(&listed, manifest) => return Ok(LinkOutcome::Already),
        None => LinkOutcome::Linked,
    };

    let output = std::process::Command::new(program)
        .args(["plugin", "link"])
        .arg(directory)
        .arg("--enabled")
        .output()
        .map_err(|error| format!("cannot run {}: {error}", program.to_string_lossy()))?;
    if !output.status.success() {
        return Err(herdr_error(&output, program));
    }

    Ok(outcome)
}

/// The registry entry for one plugin id, wherever the JSON nests the list.
fn plugin_entry<'a>(
    value: &'a serde_json::Value,
    id: &str,
) -> Option<&'a serde_json::Map<String, serde_json::Value>> {
    match value {
        serde_json::Value::Object(map) => {
            if map.get("plugin_id").and_then(serde_json::Value::as_str) == Some(id) {
                return Some(map);
            }
            map.values().find_map(|value| plugin_entry(value, id))
        }
        serde_json::Value::Array(items) => items.iter().find_map(|value| plugin_entry(value, id)),
        _ => None,
    }
}

/// Whether the JSON from `plugin list` names this manifest path.
fn manifest_listed(value: &serde_json::Value, manifest: &Path) -> bool {
    match value {
        serde_json::Value::Object(map) => {
            if map
                .get("manifest_path")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|path| same_path(Path::new(path), manifest))
            {
                return true;
            }
            map.values().any(|value| manifest_listed(value, manifest))
        }
        serde_json::Value::Array(items) => {
            items.iter().any(|value| manifest_listed(value, manifest))
        }
        _ => false,
    }
}

fn same_path(left: &Path, right: &Path) -> bool {
    let normalized =
        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    normalized(left) == normalized(right)
}

/// Extracts Herdr's own message, preferring the JSON error body it prints.
fn herdr_error(output: &std::process::Output, program: &OsStr) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(stdout.trim())
        && let Some(error) = value.get("error")
    {
        let code = error.get("code").and_then(serde_json::Value::as_str);
        let message = error
            .get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .trim();
        return match (code, message.is_empty()) {
            (Some(code), false) => format!("{code}: {message}"),
            (_, false) => message.to_string(),
            _ => error.to_string(),
        };
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    if !stderr.trim().is_empty() {
        return stderr.trim().to_string();
    }
    format!(
        "{} exited with {}",
        program.to_string_lossy(),
        output.status
    )
}

/// Runs Herdr and returns its stdout, or its complaint as an error.
fn run_herdr(program: &OsStr, arguments: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new(program)
        .args(arguments)
        .output()
        .map_err(|error| format!("cannot run {}: {error}", program.to_string_lossy()))?;

    if !output.status.success() {
        return Err(herdr_error(&output, program));
    }

    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// The Herdr executable: `QUORGI_HERDR` when set, which is how tests observe calls
/// without a live server; then `HERDR_BIN_PATH`, which Herdr injects into an action's
/// environment — an action cannot trust `PATH` to find the binary that started it;
/// `herdr` from PATH otherwise.
fn herdr_program() -> OsString {
    non_empty_var("QUORGI_HERDR")
        .or_else(|| non_empty_var("HERDR_BIN_PATH"))
        .unwrap_or_else(|| OsString::from("herdr"))
}

/// Asks the running Herdr server to reload `config.toml`, returning its complaint.
fn reload() -> Result<(), String> {
    let program = herdr_program();
    let output = std::process::Command::new(&program)
        .args(["server", "reload-config"])
        .output()
        .map_err(|error| format!("cannot run {}: {error}", program.to_string_lossy()))?;

    if output.status.success() {
        return Ok(());
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    if detail.is_empty() {
        Err(format!(
            "{} exited with {}",
            program.to_string_lossy(),
            output.status
        ))
    } else {
        Err(detail.to_string())
    }
}

/// Starts one detached refresh per account the printed line cannot answer for.
///
/// `accounts` and `snapshots` are parallel and already limited to the accounts the
/// line can show: the `[tabbar] accounts` selection, cut at `max_accounts`. An account
/// the tab bar is configured not to show therefore never gets a child (C1).
///
/// The set then goes through [`trigger::pending`], which drops fresh data, the
/// accounts this build has no adapter for, and any account listed twice. On top of
/// that, nothing is started while another process holds the account lock: the lock
/// *is* the in-flight marker (C28), and its holder is already doing the work.
///
/// The child re-checks the interval and the backoff inside its own coordinator call,
/// so this deliberately does not duplicate those gates: scheduling stays in one place,
/// and the worst a missed gate can cost here is one child that does nothing. A spawn
/// that fails is ignored — the tab bar has already printed.
fn refresh_in_background(
    environment: &Environment,
    config: &Config,
    accounts: &[&Account],
    snapshots: &[Option<Snapshot>],
    now: Timestamp,
) {
    let candidates: Vec<trigger::Candidate<'_>> = accounts
        .iter()
        .zip(snapshots)
        .map(|(account, snapshot)| trigger::Candidate {
            account,
            snapshot: snapshot.as_ref(),
            policy: policy(config, account),
        })
        .collect();

    for account in trigger::pending(&candidates, now) {
        if AccountLock::held_since(&environment.locks, &account.id).is_some() {
            continue;
        }

        let _ = trigger::spawn(&account.id);
    }
}

/// The per-account loop both commands share: policy lookup, the refresh decision,
/// diagnostics and the report the printer needs.
///
/// `live` is `None` for a cached read. The trigger decides two things: an implicit
/// run reuses fresh data and turns a lock timeout into an output-only `unavailable`
/// snapshot, while an explicit run ignores backoff and fails the command when an
/// account did not end up `ok`.
fn gather(
    environment: &Environment,
    parsed: &Parsed,
    config: &Config,
    accounts: Vec<&Account>,
    live: Option<&dyn HttpClient>,
    trigger: Trigger,
) -> Result<(Vec<Report>, bool), ExitCode> {
    // A piped run prints each account's diagnostics as they happen, which is the
    // order they have always arrived in.
    gather_with(
        environment,
        parsed,
        config,
        accounts,
        live,
        trigger,
        &mut |_report, lines| {
            for line in lines {
                eprintln!("{line}");
            }
        },
    )
}

/// [`gather`] with a window on its progress: the callback sees each report as it
/// lands, with the diagnostic lines that belong to it, so a terminal can redraw
/// while the accounts after it are still being asked.
fn gather_with(
    environment: &Environment,
    parsed: &Parsed,
    config: &Config,
    accounts: Vec<&Account>,
    live: Option<&dyn HttpClient>,
    trigger: Trigger,
    on_account: &mut dyn FnMut(&Report, &[String]),
) -> Result<(Vec<Report>, bool), ExitCode> {
    let clock = SystemClock;
    let coordinator = Coordinator::new(
        &environment.store,
        &environment.state,
        &environment.locks,
        &clock,
    );
    let mut reports = Vec::with_capacity(accounts.len());
    let mut failed = false;

    for account in accounts {
        let Some(policy) = policy(config, account) else {
            return Err(fail(&no_adapter(account)));
        };

        // What this account owes stderr, in the order it always printed: a timeout
        // first, then the held note, then the verbose diagnostics.
        let mut lines = Vec::new();
        let mut note = None;
        let snapshot = match live {
            None => environment
                .store
                .load(&account.id)
                .unwrap_or_else(|| Snapshot::unrefreshed(account)),
            Some(client) => {
                let outcome = coordinator.run(account, trigger, policy, |now| {
                    attempt(account, client, &environment.secrets, now)
                });
                note = outcome.as_ref().ok().map(describe_outcome);

                match outcome {
                    // Reused is a legitimate outcome: the minimum interval has not
                    // elapsed, or another process just refreshed the same account.
                    Ok(Outcome::Reused(snapshot) | Outcome::Refreshed(snapshot)) => snapshot,
                    Ok(Outcome::TimedOut(previous)) => {
                        if trigger == Trigger::Explicit {
                            lines.push(format!(
                                "error: timed out waiting for another quorgi refresh of {}; nothing written",
                                account.id
                            ));
                            failed = true;
                        }
                        lines.extend(held_note(parsed.verbose, environment, account));
                        if trigger == Trigger::Explicit {
                            previous.unwrap_or_else(|| Snapshot::unrefreshed(account))
                        } else {
                            busy(account, previous)
                        }
                    }
                    Err(error) => {
                        return Err(fail(&format!("cannot refresh {}: {error}", account.id)));
                    }
                }
            }
        };

        lines.extend(diagnostic_lines(parsed.verbose, account, note, &snapshot));
        if trigger == Trigger::Explicit && snapshot.status != Status::Ok {
            failed = true;
        }
        let report = Report {
            snapshot,
            label: account.label.clone(),
            ttl_secs: policy.ttl_secs,
        };
        on_account(&report, &lines);
        reports.push(report);
    }

    Ok((reports, failed))
}

/// Reads config and prepares the stores. Only hard errors reach the caller.
/// Everything a command reads, or the reason it cannot start.
///
/// A missing config file is not a problem: a fresh install has none, and every command
/// already handles an empty account list. Everything else here is — and it is a value
/// rather than an exit code because the tab bar and the popup have no stderr anybody
/// sees (`startup`).
fn environment() -> Result<Environment, StartupProblem> {
    let paths = Paths::from_env();
    if let Err(error) = paths.ensure_layout() {
        return Err(StartupProblem::new(
            "cannot write data",
            format!("cannot prepare the data directory: {error}"),
            "quorgi doctor",
        ));
    }

    let config_path = paths.config_file();
    let (config, config_present) = match config::load(&config_path, PROVIDER_IDS) {
        Ok(Some(config)) => (config, true),
        Ok(None) => (Config::default(), false),
        Err(error) => {
            return Err(StartupProblem::new(
                "invalid config",
                error.to_string(),
                "quorgi doctor",
            ));
        }
    };

    Ok(Environment {
        config,
        config_present,
        config_path,
        store: SnapshotStore::new(paths.snapshots_dir()),
        state: StateStore::new(paths.state_file()),
        locks: paths.locks_dir(),
        secrets: paths.secrets_file(),
    })
}

/// One refresh attempt: resolve the credential, then let the adapter fetch.
///
/// The credential is resolved in core, so the adapter is handed a token and never
/// learns where it came from. A resolution failure is an attempt that produced no
/// data; the coordinator turns it into a snapshot without erasing the last one.
fn attempt(
    account: &Account,
    http: &dyn HttpClient,
    secrets: &Path,
    now: Timestamp,
) -> Result<Observation, Failure> {
    let credential = credential::resolve(&account.credential, secrets, now)?;
    let context = FetchContext {
        http,
        now,
        credential: &credential,
    };
    fetch(account, &context)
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
fn policy(config: &Config, account: &Account) -> Option<RefreshPolicy> {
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

/// The diagnostic lines one account owes `--verbose`, redacted. Returned rather
/// than printed: a streamed report keeps them off the screen until its frame is
/// final, where they cannot cut a redraw in half.
fn diagnostic_lines(
    verbose: bool,
    account: &Account,
    note: Option<&str>,
    snapshot: &Snapshot,
) -> Vec<String> {
    let mut lines = Vec::new();
    if !verbose {
        return lines;
    }

    if let Some(note) = note {
        lines.push(format!("diag: {}: {note}", account.id));
    }
    lines.push(format!(
        "diag: {}: status {}",
        account.id,
        snapshot.status.as_str()
    ));
    if let Some(error) = &snapshot.error {
        lines.push(format!("diag: {}: {}", account.id, redact(&error.message)));
    }
    lines
}

/// Says when the holder of a contended lock started, so `--verbose` explains a wait.
///
/// The lock file records the moment for exactly this: a timeout is silent about why
/// it lasted as long as it did.
fn held_note(verbose: bool, environment: &Environment, account: &Account) -> Vec<String> {
    if !verbose {
        return Vec::new();
    }
    AccountLock::held_since(&environment.locks, &account.id)
        .map(|since| vec![format!("diag: {}: refreshing since {since}", account.id)])
        .unwrap_or_default()
}

/// The report for one snapshot, which carries everything the printer looks up.
fn report_for<'a>(reports: &'a [Report], snapshot: &Snapshot) -> Option<&'a Report> {
    reports
        .iter()
        .find(|report| report.snapshot.account == snapshot.account)
}

/// The report as text: the ledger on a terminal a person is reading, the
/// byte-stable envelope everywhere else.
///
/// A pipe is a contract — the pane's degraded mode and the tests compare those
/// bytes — so only a sized terminal gets the ledger, and a terminal that says no to
/// colour (`NO_COLOR`, `TERM=dumb`) gets the same ledger without one escape byte.
fn print(reports: &[Report], json: bool, display: &DisplayConfig) {
    let now = Timestamp::now();
    let snapshots: Vec<&Snapshot> = reports.iter().map(|report| &report.snapshot).collect();

    if json {
        println!(
            "{}",
            envelope::render_json_at_with(&snapshots, now, |snapshot| {
                report_for(reports, snapshot).map(|report| report.ttl_secs)
            })
        );
        return;
    }

    if let Some(ledger) = ledger_for_terminal(reports, display, now) {
        println!("{ledger}");
        return;
    }

    print!(
        "{}",
        envelope::render_text_at_with(
            &snapshots,
            now,
            |snapshot| report_for(reports, snapshot).map(|report| report.ttl_secs),
            |snapshot| report_for(reports, snapshot).map(|report| report.label.clone()),
        )
    );
}

/// The report as the quota ledger, when stdout is a terminal.
///
/// Anything less certain than a terminal keeps the text contract; the colour
/// decision follows the terminal's own answer, not a flag of ours. A terminal that
/// cannot report its width gets the 80 columns the ledger is designed around.
fn ledger_for_terminal(
    reports: &[Report],
    display: &DisplayConfig,
    now: Timestamp,
) -> Option<String> {
    if !io::stdout().is_terminal() {
        return None;
    }
    let columns = crossterm::terminal::size().map_or(80, |(columns, _)| columns);

    let entries: Vec<pane::Entry<'_>> = reports
        .iter()
        .map(|report| pane::Entry {
            label: &report.label,
            provider: report.snapshot.provider.as_str(),
            snapshot: Some(&report.snapshot),
            ttl_secs: Some(report.ttl_secs),
            refreshing: false,
        })
        .collect();
    let view = pane::View {
        entries: &entries,
        display,
        now,
        refreshing: false,
        refresh_ready: true,
        spinner_frame: 0,
        notice: None,
        scroll: 0,
    };

    let lines = ledger::lines(&view, columns);
    Some(if colour() {
        ledger::ansi(&lines)
    } else {
        ledger::plain(&lines)
    })
}

/// Whether escape codes are welcome: `NO_COLOR` set to anything non-empty, or a
/// `TERM` of `dumb`, are the two standard ways a terminal says no.
fn colour() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
        && std::env::var("TERM").as_deref() != Ok("dumb")
}

/// The width a streamed report draws to, when drawing is worth it: a terminal that
/// is not `dumb` and will say its size. A pipe keeps the one-print contract.
fn stream_target() -> Option<u16> {
    if !io::stdout().is_terminal() {
        return None;
    }
    if std::env::var("TERM").as_deref() == Ok("dumb") {
        return None;
    }

    let (columns, _) = crossterm::terminal::size().ok()?;
    Some(columns)
}

// --- the streamed report ------------------------------------------------------

/// One frame at a time, each replacing the one above it: cursor up the height of
/// the last frame, clear to the end of the screen, write the next.
///
/// A frame identical to the one before it writes nothing, so a refresh that changed
/// no cell does not flicker.
struct Redraw {
    width: u16,
    colour: bool,
    /// The lines the last frame took; where the cursor has to climb from.
    painted: usize,
    /// The last frame as plain text, for the nothing-changed test.
    last: String,
}

impl Redraw {
    fn new(width: u16, colour: bool) -> Self {
        Self {
            width,
            colour,
            painted: 0,
            last: String::new(),
        }
    }

    /// The bytes the next frame would write, or `None` when it says the same thing
    /// as the last one. Pure: the writing happens in [`Redraw::draw`], so the
    /// sequence of escapes is assertable without a terminal.
    fn next(&mut self, lines: &[Line<'static>]) -> Option<String> {
        let plain = ledger::plain(lines);
        if plain == self.last {
            return None;
        }

        let mut out = String::new();
        if self.painted > 0 {
            out.push_str(&format!("\x1b[{}A\x1b[J", self.painted));
        }
        let frame = if self.colour {
            ledger::ansi(lines)
        } else {
            plain.clone()
        };
        out.push_str(&frame);
        out.push('\n');

        self.painted = frame.lines().count();
        self.last = plain;
        Some(out)
    }

    fn draw(&mut self, lines: &[Line<'static>]) {
        let Some(bytes) = self.next(lines) else {
            return;
        };

        let mut out = io::stdout().lock();
        let _ = out.write_all(bytes.as_bytes());
        let _ = out.flush();
    }
}

/// `get` and `refresh` on a terminal: the cached frame first, then a redraw each
/// time an account lands, then one final frame and the diagnostics it buffered.
///
/// A blank wait is what this replaces: the first frame is on the screen before the
/// first socket opens, and every account that finishes replaces it in place, so the
/// scrollback keeps exactly one frame — the last.
fn stream(
    environment: &Environment,
    parsed: &Parsed,
    config: &Config,
    accounts: Vec<&Account>,
    client: &dyn HttpClient,
    trigger: Trigger,
    width: u16,
) -> Result<(Vec<Report>, bool), ExitCode> {
    let mut redraw = Redraw::new(width, colour());
    let mut reports: Vec<Report> = Vec::new();
    let mut buffered: Vec<String> = Vec::new();

    draw_streamed(&mut redraw, &accounts, &reports, environment, false);

    let result = gather_with(
        environment,
        parsed,
        config,
        accounts.clone(),
        Some(client),
        trigger,
        &mut |report, lines| {
            reports.push(report.clone());
            buffered.extend(lines.iter().cloned());
            draw_streamed(&mut redraw, &accounts, &reports, environment, false);
        },
    );

    // The asking is over: whatever never landed says `not refreshed yet`, never
    // `refreshing…`, and the diagnostics land below the final frame, where they
    // cannot cut a redraw in half.
    draw_streamed(&mut redraw, &accounts, &reports, environment, true);
    for line in buffered {
        eprintln!("{line}");
    }

    result
}

/// The frame as it stands mid-refresh: an account the loop has finished keeps its
/// report, the rest show what the store holds and say they are being asked.
fn draw_streamed(
    redraw: &mut Redraw,
    accounts: &[&Account],
    reports: &[Report],
    environment: &Environment,
    final_frame: bool,
) {
    let caches: Vec<Option<Snapshot>> = accounts
        .iter()
        .map(|account| {
            reports
                .iter()
                .any(|report| report.snapshot.account == account.id)
                .then(|| environment.store.load(&account.id))
                .flatten()
        })
        .collect();

    let entries: Vec<pane::Entry<'_>> = accounts
        .iter()
        .zip(&caches)
        .map(|(account, cache)| {
            match reports
                .iter()
                .find(|report| report.snapshot.account == account.id)
            {
                Some(report) => pane::Entry {
                    label: &report.label,
                    provider: report.snapshot.provider.as_str(),
                    snapshot: Some(&report.snapshot),
                    ttl_secs: Some(report.ttl_secs),
                    refreshing: false,
                },
                None => pane::Entry {
                    label: &account.label,
                    provider: account.provider.as_str(),
                    snapshot: cache.as_ref(),
                    ttl_secs: crate::policy(&environment.config, account).map(|p| p.ttl_secs),
                    refreshing: !final_frame,
                },
            }
        })
        .collect();

    let view = pane::View {
        entries: &entries,
        display: &environment.config.display,
        now: Timestamp::now(),
        refreshing: false,
        refresh_ready: true,
        spinner_frame: 0,
        notice: None,
        scroll: 0,
    };
    redraw.draw(&ledger::lines(&view, redraw.width));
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

/// The one line a command prints when there is no config file at all.
///
/// A fresh install is not an error, so this stays a hint and the command still
/// succeeds. Only the commands whose output a person reads directly say it here: the
/// tab bar and the pane have no stderr anybody sees, and word the same absence in their
/// own one line instead.
fn hint_missing_config(environment: &Environment) {
    if !environment.config_present {
        eprintln!(
            "hint: no config file at {}; no accounts to show",
            environment.config_path.display()
        );
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("error: {}", redact(message));
    ExitCode::from(2)
}

/// A one-shot command that cannot start: the whole message, then what to run.
///
/// This is the stderr shape `get` and `refresh` have always had, kept for the commands
/// whose output a person reads directly. The tab bar and the pane word the same value
/// for surfaces that have no stderr anybody sees.
fn fail_problem(problem: &StartupProblem) -> ExitCode {
    for (index, line) in problem.lines().iter().enumerate() {
        if index == 0 {
            eprintln!("error: {}", redact(line));
        } else {
            eprintln!("{}", redact(line));
        }
    }

    ExitCode::from(2)
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("error: {message}\n{USAGE}");
    ExitCode::from(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_passes_the_size_through_herdrs_pane_open_flags() {
        let arguments = open_arguments("84", "26");

        assert_eq!(
            &arguments[..11],
            [
                "plugin",
                "pane",
                "open",
                "--plugin",
                "quorgi",
                "--entrypoint",
                "pane",
                "--placement",
                "popup",
                "--width",
                "84"
            ]
        );
        assert_eq!(&arguments[11..], ["--height", "26"]);
    }

    #[test]
    fn a_redraw_replaces_the_frame_above_and_skips_one_that_changed_nothing() {
        let mut redraw = Redraw::new(64, false);

        let first = redraw
            .next(&[Line::raw("one"), Line::raw("two")])
            .expect("a first frame");
        assert!(
            !first.contains('\x1b'),
            "nothing to climb over yet: {first:?}"
        );
        assert_eq!(first, "one\ntwo\n");

        assert!(
            redraw.next(&[Line::raw("one"), Line::raw("two")]).is_none(),
            "an unchanged frame writes nothing"
        );

        let second = redraw
            .next(&[Line::raw("one"), Line::raw("two"), Line::raw("three")])
            .expect("a changed frame");
        assert!(
            second.starts_with("\x1b[2A\x1b[J"),
            "climb two lines, then clear: {second:?}"
        );
        assert!(second.ends_with("one\ntwo\nthree\n"), "{second:?}");
    }
}
