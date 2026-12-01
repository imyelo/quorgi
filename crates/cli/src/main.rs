//! `quorgi` — a local-first observer for AI subscription quotas.
//!
//! `refresh` fetches one account (or all enabled accounts), normalises the answer
//! and writes a snapshot. `get` refreshes by default and reads the same snapshots,
//! while `get --cached-only` never opens a socket. On a terminal, `get` and
//! `refresh` stream the ledger: the mascot above it, the cached frame first, a
//! redraw each time an account lands, one final frame; on a pipe they keep the
//! byte-stable text.
//! `tabbar` prints one line from the snapshots and starts a detached refresh for
//! accounts whose data is stale — that is the only query it ever makes, and
//! `[tabbar] trigger_refresh = false` removes it.
//! `pane` draws the same snapshots in a terminal, asks for a refresh behind the first
//! frame and again as rows go stale while it stays open, and falls back to `get`'s
//! text when its stdout is not a terminal.
//! `open` asks Herdr for the popup height the stored data needs.
//!
//! The first two commands go through the coordinator, which owns the per-account
//! lock, the minimum interval and the failure backoff. One command invocation is a
//! sequence of independent per-account decisions: one account's lock or backoff never
//! delays another's output.
//!
//! That sequence is not this crate's: `quorgi` opens the configuration, decides
//! which accounts exist, runs the refresh loop and joins an account with its snapshot
//! (ADR-0011). What stays here is what a surface alone can answer — argv, exit codes,
//! whether stdout is a terminal, the ledger's bytes, and starting the tab bar's
//! detached child.
//!
//! `doctor` is the exception: it diagnoses the same files without opening a socket,
//! and `setup` installs the tab bar and the popup plugin into Herdr.
//!
//! `auth login` is the only command that obtains a credential instead of reading one:
//! it runs the provider's device flow and writes a managed credential (ADR-0006).
//!
//! `mcp` serves the same use cases to a model context protocol host over stdio, in one
//! process for the life of the host's session. Its stdout is protocol only; diagnostics
//! go to stderr, and every tool call reopens the configuration the way a CLI command
//! does.

mod accounts;
mod art;
mod auth;
mod doctor;
mod ledger;
mod mcp;
mod pane;
mod settings;

use std::ffi::{OsStr, OsString};
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use ratatui::text::Line;

use quorgi::{App, Report, StartupProblem};
use quorgi_core::config::{self, Config, DisplayConfig};
use quorgi_core::coordinator::Trigger;
use quorgi_core::domain::{Account, AccountId, Snapshot};
use quorgi_core::envelope;
use quorgi_core::paths::Paths;
use quorgi_core::plugin;
use quorgi_core::redact::redact;
use quorgi_core::setup;
use quorgi_core::tabbar;
use quorgi_providers::http::{HttpClient, ReqwestClient};
use quorgi_providers::short as provider_short;

const USAGE: &str = "usage: quorgi get [<account>] [--cached-only] [--verbose] [--json]\n       quorgi refresh [<account>] [--verbose] [--json]\n       quorgi pane\n       quorgi open\n       quorgi tabbar\n       quorgi accounts list [--json]\n       quorgi accounts add --id <id> --provider <provider> [flags]\n       quorgi accounts discover [--json]\n       quorgi settings read\n       quorgi settings apply\n       quorgi settings check-keychain <provider>\n       quorgi auth login <account> [--timeout <seconds>]\n       quorgi mcp [--verbose]\n       quorgi setup [--apply] [--config <path>] [--plugin-dir <path>]\n       quorgi doctor [--json]\n       quorgi --version";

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
            pane::run(App::open)
        }
        "open" => open(arguments),
        "tabbar" => tabbar(arguments),
        "accounts" => accounts::run(arguments),
        "settings" => settings::run(arguments),
        "auth" => auth::run(arguments),
        "mcp" => mcp::run(arguments),
        "setup" => setup(arguments),
        "doctor" => doctor::run(arguments),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        "version" | "--version" | "-V" => {
            println!("quorgi {}", env!("CARGO_PKG_VERSION"));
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

fn get(arguments: impl Iterator<Item = String>) -> ExitCode {
    let parsed = match parse(arguments, true) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let environment = match App::open() {
        Ok(environment) => environment,
        Err(problem) => return fail_problem(&problem),
    };
    hint_missing_config(&environment);

    let accounts = match environment.accounts(parsed.account.as_deref()) {
        Ok(accounts) => accounts,
        Err(error) => return fail(&error.to_string()),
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
        && let (Some((columns, rows)), Some(client)) = (stream_target(), live)
    {
        return match stream(
            &environment,
            parsed.verbose,
            accounts,
            client,
            Trigger::Implicit,
            columns,
            rows,
        ) {
            Ok(_) => ExitCode::SUCCESS,
            Err(code) => code,
        };
    }

    let (reports, _) = match gather(
        &environment,
        parsed.verbose,
        &accounts,
        live,
        Trigger::Implicit,
    ) {
        Ok(result) => result,
        Err(code) => return code,
    };

    print(&reports, parsed.json, &environment.config.display);
    ExitCode::SUCCESS
}

fn refresh(arguments: impl Iterator<Item = String>) -> ExitCode {
    let parsed = match parse(arguments, false) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };

    let environment = match App::open() {
        Ok(environment) => environment,
        Err(problem) => return fail_problem(&problem),
    };
    hint_missing_config(&environment);

    let accounts = match environment.accounts(parsed.account.as_deref()) {
        Ok(accounts) => accounts,
        Err(error) => return fail(&error.to_string()),
    };

    let client = match ReqwestClient::new() {
        Ok(client) => client,
        Err(error) => return fail(&format!("cannot prepare the HTTP client: {error}")),
    };

    // The streamed frames carry the same failure flag the one-shot print does.
    if !parsed.json
        && let Some((columns, rows)) = stream_target()
    {
        let (_, failed) = match stream(
            &environment,
            parsed.verbose,
            accounts,
            &client,
            Trigger::Explicit,
            columns,
            rows,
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
        parsed.verbose,
        &accounts,
        Some(&client),
        Trigger::Explicit,
    ) {
        Ok(result) => result,
        Err(code) => return code,
    };

    print(&reports, parsed.json, &environment.config.display);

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

    let (width, height) = match App::open() {
        Ok(environment) => {
            let pane = &environment.config.pane;
            let height = match pane.height {
                // The person asked for a height; spend it as written.
                Some(_) => plugin::height_label(pane),
                None => pane::popup_height(&environment, colour()).map_or_else(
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
    let environment = match App::open() {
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
    let snapshots = environment.snapshots(&accounts);
    let entries = tabbar_entries(&environment, &accounts, &snapshots);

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

/// The tab-bar entries for one account list: the shared join, plus the short name the
/// provider states for its own product, which only the tab bar prints.
fn tabbar_entries<'a>(
    environment: &App,
    accounts: &[&'a Account],
    snapshots: &'a [Option<Snapshot>],
) -> Vec<tabbar::Entry<'a>> {
    environment
        .entries(accounts, snapshots)
        .into_iter()
        .map(|entry| tabbar::Entry {
            id: entry.account.id.as_str(),
            label: &entry.account.label,
            provider: entry.account.provider.as_str(),
            short: provider_short(entry.account.provider.as_str()),
            snapshot: entry.snapshot,
            ttl_secs: entry.ttl_secs,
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
    match config::load(&paths.config_file(), quorgi_providers::PROVIDER_IDS) {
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
    let config_path = paths.config_file();
    let config = match config::load(&config_path, quorgi_providers::PROVIDER_IDS) {
        Ok(Some(config)) => config,
        Ok(None) => return Preview::default(),
        Err(error) => {
            eprintln!("hint: preview unavailable: {error}");
            return Preview::default();
        }
    };

    // Built without `open`: a preview is a dry run, and `open` prepares the data
    // directory, which a run that touches nothing must not do.
    let environment = App::new(config, true, config_path, &paths);
    let accounts = tabbar_accounts(&environment.config);
    let snapshots = environment.snapshots(&accounts);
    let entries = tabbar_entries(&environment, &accounts, &snapshots);

    Preview {
        line: tabbar::render(&entries, &environment.config.tabbar, Timestamp::now()),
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
    environment: &App,
    accounts: &[&Account],
    snapshots: &[Option<Snapshot>],
    now: Timestamp,
) {
    for account in environment.pending_refreshes(accounts, snapshots, now) {
        let _ = spawn_refresh(&account.id);
    }
}

/// Starts one detached `quorgi get <account>` and returns without waiting for it.
///
/// The command is this same binary, resolved from the running process, so the child
/// reads the same config, the same `QUORGI_HOME` and the same snapshots. Its refresh
/// goes through the ordinary coordinator path: the account lock, the minimum interval
/// and the failure backoff all apply to it exactly as they apply to a hand-typed
/// `get`, which is why a failing account is not retried on every host tick.
///
/// Which program to start is a surface's own answer, so it is asked here rather than
/// in the application layer: an MCP server runs the same use cases in-process and must
/// not be handed the CLI's argv.
///
/// The child gets its own process group. Herdr runs the tab bar command as a group
/// leader and kills that whole group when the command exits (`StatusCommandGuard` in
/// herdr 0.9.5), so a child left in the command's group would be killed before it
/// could reach the provider. The new group is what lets the refresh outlive the
/// command; it is still one short-lived request, not a daemon.
///
/// The spawned `Child` is dropped at once: the tab bar has already printed its line,
/// and nothing it could read from the child would change it.
fn spawn_refresh(account: &AccountId) -> io::Result<()> {
    let program = std::env::current_exe()?;

    let mut command = std::process::Command::new(program);
    command
        .arg("get")
        .arg(account.as_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // A new process group with the child as leader; the tab bar command's group
        // can then be killed on its exit without taking this refresh with it.
        command.process_group(0);
    }

    let child = command.spawn()?;

    // Dropping the handle is the whole detachment: no `wait`, and no signal sent.
    // When this process exits the child is adopted by the OS and reaped there.
    drop(child);
    Ok(())
}

/// The per-account loop both commands share, with the diagnostics going to stderr as
/// each account lands: the order they have always arrived in.
fn gather(
    environment: &App,
    verbose: bool,
    accounts: &[&Account],
    live: Option<&dyn HttpClient>,
    trigger: Trigger,
) -> Result<(Vec<Report>, bool), ExitCode> {
    environment
        .query(accounts, live, trigger, verbose, &mut |_report, lines| {
            for line in lines {
                eprintln!("{line}");
            }
        })
        .map_err(|error| fail(&error.to_string()))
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
        println!("{}", quorgi::envelope_json(reports));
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
    let (columns, rows) = crossterm::terminal::size().unwrap_or((80, 24));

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
        pose: art::Pose::Idle(art::Idle::Rest),
    };

    // The mascot answers the terminal's colour question itself: its eyes and
    // nose are pixels when the terminal paints them and gaps when it does not.
    let colour = colour();
    let lines = frame(&view, columns, rows, colour);
    Some(if colour {
        ledger::ansi(&lines)
    } else {
        ledger::plain(&lines)
    })
}

/// The frame a terminal shows: the ledger, with the mascot above it when the
/// terminal has room for both.
///
/// The mascot is a signature, not data, so it never pushes the ledger out of
/// the way: a terminal too narrow for it, or too short for it and a readable
/// ledger, gets the ledger alone. Which pose it is in is the view's own
/// [`pane::View::pose`].
fn frame(view: &pane::View<'_>, columns: u16, rows: u16, colour: bool) -> Vec<Line<'static>> {
    let mut lines = ledger::lines(view, columns);

    // The mascot is colour art: a terminal that says no to colour gets the
    // ledger alone rather than half blocks with nothing to say. The corgi sits
    // on the table's rule: the air it pops up into is above it, not below.
    if colour && let Some(mascot) = art::lines_at(columns, rows, view.pose) {
        lines.splice(0..0, mascot);
    }

    lines
}

/// Whether the mascot will come over the ledger when the stream opens: the
/// colour and the room [`art::lines`] already asks for. A terminal that gets no
/// mascot gets no wait for one either.
fn entering(colour: bool, columns: u16, rows: u16) -> bool {
    colour && art::lines(columns, rows).is_some()
}

/// How long the settled corgi holds still in the stream before it blinks once
/// for the road: long enough to read as "it lives here", short enough that the
/// asking is not kept waiting.
const BLINK_AFTER: Duration = Duration::from_millis(300);

/// How long that one blink stays closed: the middle of the idle's blink, since
/// the stream draws its one blink on a fixed clock rather than at random.
const BLINK_HOLD: Duration = Duration::from_millis(140);

/// Whether escape codes are welcome: `NO_COLOR` set to anything non-empty, or a
/// `TERM` of `dumb`, are the two standard ways a terminal says no.
fn colour() -> bool {
    std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty())
        && std::env::var("TERM").as_deref() != Ok("dumb")
}

/// The size a streamed report draws to, when drawing is worth it: a terminal
/// that is not `dumb` and will say its size. A pipe keeps the one-print
/// contract.
fn stream_target() -> Option<(u16, u16)> {
    if !io::stdout().is_terminal() {
        return None;
    }
    if std::env::var("TERM").as_deref() == Ok("dumb") {
        return None;
    }

    crossterm::terminal::size().ok()
}

// --- the streamed report ------------------------------------------------------

/// One frame at a time, each replacing the one above it: cursor up the height of
/// the last frame, clear to the end of the screen, write the next.
///
/// A frame identical to the one before it writes nothing, so a refresh that changed
/// no cell does not flicker.
struct Redraw {
    width: u16,
    rows: u16,
    colour: bool,
    /// The lines the last frame took; where the cursor has to climb from.
    painted: usize,
    /// The last frame as plain text, for the nothing-changed test.
    last: String,
}

impl Redraw {
    fn new(width: u16, rows: u16, colour: bool) -> Self {
        Self {
            width,
            rows,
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
    environment: &App,
    verbose: bool,
    accounts: Vec<&Account>,
    client: &dyn HttpClient,
    trigger: Trigger,
    width: u16,
    rows: u16,
) -> Result<(Vec<Report>, bool), ExitCode> {
    let mut redraw = Redraw::new(width, rows, colour());
    let mut reports: Vec<Report> = Vec::new();
    let mut buffered: Vec<String> = Vec::new();

    // The mascot's entrance plays over the first, cached frame: the paws hook
    // over the ledger's edge, the left a beat before the right, then the head
    // pops up between them with its ears still flat and the ears whip up as
    // it lands — and one blink once it is up, because a dog that has just
    // arrived looks around. Every frame replaces the one before it in place,
    // so the scrollback keeps exactly one frame, and a terminal that shows no
    // mascot skips the show and its wait.
    if entering(redraw.colour, width, rows) {
        // Each frame is due at its own instant on one clock, so the time a
        // frame takes to draw is not added to the hold after it.
        let mut due = Instant::now();
        for (pose, hold) in art::ENTRANCE {
            draw_streamed(&mut redraw, &accounts, &reports, environment, false, pose);
            due += hold;
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }

        draw_streamed(
            &mut redraw,
            &accounts,
            &reports,
            environment,
            false,
            art::Pose::Idle(art::Idle::Rest),
        );
        std::thread::sleep(BLINK_AFTER);
        draw_streamed(
            &mut redraw,
            &accounts,
            &reports,
            environment,
            false,
            art::Pose::Idle(art::Idle::Blink),
        );
        std::thread::sleep(BLINK_HOLD);
    } else {
        draw_streamed(
            &mut redraw,
            &accounts,
            &reports,
            environment,
            false,
            art::Pose::Idle(art::Idle::Rest),
        );
    }

    let result = environment
        .query(
            &accounts,
            Some(client),
            trigger,
            verbose,
            &mut |report, lines| {
                reports.push(report.clone());
                buffered.extend(lines.iter().cloned());
                draw_streamed(
                    &mut redraw,
                    &accounts,
                    &reports,
                    environment,
                    false,
                    art::Pose::Idle(art::Idle::Rest),
                );
            },
        )
        .map_err(|error| fail(&error.to_string()));

    // The asking is over: whatever never landed says `not refreshed yet`, never
    // `refreshing…`, and the diagnostics land below the final frame, where they
    // cannot cut a redraw in half.
    draw_streamed(
        &mut redraw,
        &accounts,
        &reports,
        environment,
        true,
        art::Pose::Idle(art::Idle::Rest),
    );
    for line in buffered {
        eprintln!("{line}");
    }

    result
}

/// The frame as it stands mid-refresh: an account the loop has finished keeps its
/// report, the rest show what the store holds and say they are being asked.
///
/// `pose` is what the mascot is doing in this frame; the steady state is the
/// idle rest.
fn draw_streamed(
    redraw: &mut Redraw,
    accounts: &[&Account],
    reports: &[Report],
    environment: &App,
    final_frame: bool,
    pose: art::Pose,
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
                    ttl_secs: environment.policy(account).map(|p| p.ttl_secs),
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
        pose,
    };
    redraw.draw(&frame(&view, redraw.width, redraw.rows, redraw.colour));
}

/// The one line a command prints when there is no config file at all.
///
/// A fresh install is not an error, so this stays a hint and the command still
/// succeeds. Only the commands whose output a person reads directly say it here: the
/// tab bar and the pane have no stderr anybody sees, and word the same absence in their
/// own one line instead.
fn hint_missing_config(environment: &App) {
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
        let mut redraw = Redraw::new(64, 40, false);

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

    #[test]
    fn the_mascot_sits_above_the_ledger_when_the_terminal_has_room_for_both() {
        let view = pane::View {
            entries: &[],
            display: &DisplayConfig::default(),
            now: Timestamp::now(),
            refreshing: false,
            refresh_ready: true,
            spinner_frame: 0,
            notice: None,
            scroll: 0,
            pose: art::Pose::Idle(art::Idle::Rest),
        };

        let roomy = ledger::plain(&frame(&view, 80, 40, true));
        let rows: Vec<&str> = roomy.lines().collect();
        assert!(
            rows[0].trim().is_empty(),
            "the air above the corgi is blank: {roomy:?}"
        );
        assert!(
            rows[1].contains('▀') || rows[1].contains('▄'),
            "the corgi peeks over the ledger from above: {roomy:?}"
        );
        assert!(
            roomy.contains("PROVIDER"),
            "the ledger is still there: {roomy:?}"
        );

        let short = ledger::plain(&frame(&view, 64, art::ROWS, true));
        assert!(
            short.starts_with("PROVIDER"),
            "a short terminal gets the ledger alone: {short:?}"
        );

        let narrow = ledger::plain(&frame(&view, art::COLUMNS - 1, 40, true));
        assert!(
            !narrow.contains('▀') && !narrow.contains('█'),
            "a narrow terminal gets the ledger alone: {narrow:?}"
        );

        let bare = ledger::plain(&frame(&view, 80, 40, false));
        assert!(
            bare.starts_with("PROVIDER"),
            "a terminal without colour gets the ledger alone: {bare:?}"
        );
    }

    /// The corgi sits on the table: the drawing's last line is the line right
    /// before the ledger's header.
    #[test]
    fn the_drawing_sits_on_the_ledger() {
        let view = pane::View {
            entries: &[],
            display: &DisplayConfig::default(),
            now: Timestamp::now(),
            refreshing: false,
            refresh_ready: true,
            spinner_frame: 0,
            notice: None,
            scroll: 0,
            pose: art::Pose::Idle(art::Idle::Rest),
        };

        let rows: Vec<String> = ledger::plain(&frame(&view, 80, 40, true))
            .lines()
            .map(str::to_string)
            .collect();
        let last = art::ROWS as usize - 1;
        assert!(
            rows[last].contains('▀') || rows[last].contains('▄'),
            "the corgi's last line is drawn: {rows:?}"
        );
        assert!(
            rows[last + 1].contains("PROVIDER"),
            "the ledger follows the drawing: {rows:?}"
        );
    }

    #[test]
    fn the_entrance_moves_only_the_mascot() {
        let display = DisplayConfig::default();
        let at = |pose: art::Pose| pane::View {
            entries: &[],
            display: &display,
            now: Timestamp::now(),
            refreshing: false,
            refresh_ready: true,
            spinner_frame: 0,
            notice: None,
            scroll: 0,
            pose,
        };

        let rest = art::Pose::Idle(art::Idle::Rest);
        let full = frame(&at(rest), 80, 40, true);
        let below = art::ROWS as usize; // the banner

        for pose in art::ENTRANCE
            .iter()
            .map(|(pose, _)| *pose)
            .chain(std::iter::once(rest))
        {
            let part = frame(&at(pose), 80, 40, true);
            assert_eq!(
                part.len(),
                full.len(),
                "{pose:?} never changes the frame's height"
            );
            assert_eq!(
                &part[below..],
                &full[below..],
                "{pose:?}: the ledger never moves under the mascot"
            );
            assert_eq!(
                &part[..art::ROWS as usize],
                art::banner_at(80, pose).expect("the drawing").as_slice(),
                "{pose:?}: the banner is the drawing's own"
            );
        }

        // The first frame shows only the paws' band: nothing is above them yet.
        let tips = frame(&at(art::ENTRANCE[0].0), 80, 40, true);
        assert!(
            ledger::plain(&tips[..art::ROWS as usize - 1])
                .trim()
                .is_empty(),
            "the first frame has nothing above the paws"
        );
    }

    #[test]
    fn the_entrance_plays_only_where_the_mascot_can() {
        assert!(entering(true, art::COLUMNS, art::ROWS + 6));
        assert!(!entering(false, art::COLUMNS, 40), "no colour, no mascot");
        assert!(!entering(true, art::COLUMNS - 1, 40), "too narrow");
        assert!(!entering(true, art::COLUMNS, art::ROWS), "too short");
    }
}
