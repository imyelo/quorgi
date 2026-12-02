//! The use cases every quorgi surface runs.
//!
//! A surface is argv and drawing (the CLI), JSON-RPC (an MCP server), or a line of
//! text in someone else's tab bar. What they all need is the same, and it is here:
//! read the configuration, decide which accounts exist and whether one may be asked,
//! let the coordinator run a refresh, and hand back the numbers as values.
//!
//! Nothing here prints, exits, spawns a process or asks whether stdout is a terminal.
//! Those are decisions a surface has to word for itself, so this layer returns
//! [`Report`]s, [`Entry`]s and an [`Error`] a surface can turn into its own shape.
//!
//! The dependency direction is the point: `providers` depends on `core`, this crate
//! depends on both, and the surfaces depend on this crate. An MCP server can therefore
//! answer `get_usage` without a subprocess, and without a second copy of the rules
//! that decide when a request may happen.

pub mod startup;

use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use jiff::Timestamp;

use quorgi_core::clock::{Clock, SystemClock};
use quorgi_core::config::{self, Config};
pub use quorgi_core::coordinator::Trigger;
use quorgi_core::coordinator::{Coordinator, Outcome, REFRESH_TIMEOUT, RefreshPolicy};
use quorgi_core::credential::{self, ResolvedCredential};
pub use quorgi_core::domain::{Account, Status};
use quorgi_core::domain::{ErrorInfo, Failure, Observation, Snapshot};
use quorgi_core::envelope;
use quorgi_core::lock::AccountLock;
pub use quorgi_core::paths::Paths;
use quorgi_core::precondition::{self, Facts, PublicIpConfig, Verdict};
pub use quorgi_core::redact::redact;
use quorgi_core::state::StateStore;
use quorgi_core::store::SnapshotStore;
use quorgi_core::trigger;
pub use quorgi_providers::http::{HttpClient, ReqwestClient};
use quorgi_providers::{CredentialNeed, FetchContext, PROVIDER_IDS, credential_need, fetch, pubip};

pub use quorgi_core::accounts::{AccountView, render_list_json};
pub use startup::StartupProblem;

/// Everything a command reads, or the reason it cannot start.
///
/// A missing config file is not a problem: a fresh install has none, and every command
/// already handles an empty account list. Everything else is — and it is a value
/// rather than an exit code because the tab bar and the popup have no stderr anybody
/// sees ([`StartupProblem`]).
#[derive(Clone)]
pub struct App {
    pub config: Config,
    /// Whether the config file was there. A missing file is not an error — a fresh
    /// install has none — but a surface showing nothing has to be able to say which
    /// case it is in, and a default `Config` alone cannot.
    pub config_present: bool,
    /// Where the config file would be: a command that found none names it in a hint.
    pub config_path: PathBuf,
    pub store: SnapshotStore,
    pub state: StateStore,
    pub locks: PathBuf,
    /// Where `kind = "secret"` accounts are resolved from. Never created here.
    pub secrets: PathBuf,
}

/// One account as a renderer sees it: the caller has already chosen the accounts and
/// their order, and the snapshot is whatever the store holds.
///
/// The TTL travels with the pair because only this layer knows which provider an
/// account speaks to and what limits that provider is configured with. A renderer that
/// had to look it up would be asking `providers` the same question a second time.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    pub account: &'a Account,
    pub snapshot: Option<&'a Snapshot>,
    /// The TTL the account is judged against, for the stale mark.
    pub ttl_secs: Option<u64>,
}

/// Everything one account contributes to a printed answer.
///
/// The label and the TTL travel with the snapshot, so a printer does not need two
/// parallel maps keyed by account id.
#[derive(Clone)]
pub struct Report {
    pub snapshot: Snapshot,
    pub label: String,
    pub ttl_secs: u64,
}

/// Why a use case could not answer.
///
/// These are refusals and hard errors, not per-account failures: a provider that says
/// `401` still produces a snapshot, and that snapshot is the answer. What is here is
/// the case where no answer exists at all. The wording is the wording every surface
/// has always printed, so a moved rule does not move a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The caller named an account the configuration does not hold.
    UnknownAccount { id: String, known: Vec<String> },
    /// No adapter in this build can answer for that provider.
    NoAdapter { provider: String, id: String },
    /// The coordinator itself failed to run — a lock file it could not create, an
    /// unusable state directory.
    Refresh { id: String, message: String },
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownAccount { id, known } => {
                let list = if known.is_empty() {
                    "none configured".to_string()
                } else {
                    known.join(", ")
                };
                write!(
                    formatter,
                    "unknown account \"{id}\"; configured accounts: {list}"
                )
            }
            Self::NoAdapter { provider, id } => {
                write!(
                    formatter,
                    "no adapter for provider \"{provider}\" (account {id})"
                )
            }
            Self::Refresh { id, message } => {
                write!(formatter, "cannot refresh {id}: {message}")
            }
        }
    }
}

impl std::error::Error for Error {}

/// The envelope for these reports with each account judged against its own TTL at
/// `now`: the JSON `get --json` prints, from the one mapping every surface shares.
pub fn envelope_json_at(reports: &[Report], now: Timestamp) -> String {
    let snapshots: Vec<&Snapshot> = reports.iter().map(|report| &report.snapshot).collect();
    envelope::render_json_at_with(&snapshots, now, |snapshot| {
        reports
            .iter()
            .find(|report| report.snapshot.account == snapshot.account)
            .map(|report| report.ttl_secs)
    })
}

/// [`envelope_json_at`] at this instant.
pub fn envelope_json(reports: &[Report]) -> String {
    envelope_json_at(reports, Timestamp::now())
}

impl App {
    /// The use cases for this machine: the paths the process's environment names.
    pub fn open() -> Result<Self, StartupProblem> {
        Self::from_paths(&Paths::from_env())
    }

    /// The same, for a caller that resolved the paths itself (a test, a host with its
    /// own root).
    pub fn from_paths(paths: &Paths) -> Result<Self, StartupProblem> {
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

        Ok(Self::new(config, config_present, config_path, paths))
    }

    /// An app over a configuration that is already in hand, with every store under
    /// `paths`. Nothing is read and nothing is created.
    pub fn new(config: Config, config_present: bool, config_path: PathBuf, paths: &Paths) -> Self {
        Self {
            config,
            config_present,
            config_path,
            store: SnapshotStore::new(paths.snapshots_dir()),
            state: StateStore::new(paths.state_file()),
            locks: paths.locks_dir(),
            secrets: paths.secrets_file(),
        }
    }

    /// The accounts a command asks about: the one it names, or every enabled account.
    ///
    /// An id that is not in the configuration is an [`Error::UnknownAccount`] with the
    /// list of ids that are, because a typo is the common case and the fix is visible.
    pub fn accounts(&self, requested: Option<&str>) -> Result<Vec<&Account>, Error> {
        match requested {
            Some(id) => match self
                .config
                .accounts
                .iter()
                .find(|account| account.id.as_str() == id)
            {
                Some(account) => Ok(vec![account]),
                None => Err(Error::UnknownAccount {
                    id: id.to_string(),
                    known: self
                        .config
                        .accounts
                        .iter()
                        .map(|account| account.id.as_str().to_string())
                        .collect(),
                }),
            },
            None => Ok(self
                .config
                .accounts
                .iter()
                .filter(|account| account.enabled)
                .collect()),
        }
    }

    /// Every configured account as `accounts list` shows it, enabled or not, in the
    /// configuration's order. Nothing here is asked of a provider.
    pub fn account_views(&self) -> Vec<AccountView> {
        self.config
            .accounts
            .iter()
            .map(AccountView::from_account)
            .collect()
    }

    /// The TTL and interval in force for one account.
    pub fn policy(&self, account: &Account) -> Option<RefreshPolicy> {
        quorgi_providers::limits(
            account.provider.as_str(),
            self.config.providers.get(account.provider.as_str()),
        )
    }

    /// One stored snapshot per account, in the accounts' order, absent included.
    pub fn snapshots(&self, accounts: &[&Account]) -> Vec<Option<Snapshot>> {
        accounts
            .iter()
            .map(|account| self.store.load(&account.id))
            .collect()
    }

    /// One account joined with the snapshot a surface already read.
    pub fn entry<'a>(&self, account: &'a Account, snapshot: Option<&'a Snapshot>) -> Entry<'a> {
        Entry {
            account,
            snapshot,
            ttl_secs: self.policy(account).map(|policy| policy.ttl_secs),
        }
    }

    /// The render input for a list: the join every surface used to write for itself.
    pub fn entries<'a>(
        &self,
        accounts: &[&'a Account],
        snapshots: &'a [Option<Snapshot>],
    ) -> Vec<Entry<'a>> {
        accounts
            .iter()
            .zip(snapshots)
            .map(|(account, snapshot)| self.entry(account, snapshot.as_ref()))
            .collect()
    }

    /// The per-account loop every querying surface shares: policy lookup, the refresh
    /// decision, diagnostics and the report a printer needs.
    ///
    /// `live` is `None` for a cached read. The trigger decides two things: an implicit
    /// run reuses fresh data and turns a lock timeout into an output-only `unavailable`
    /// snapshot, while an explicit run ignores backoff and fails the query when an
    /// account did not end up `ok`. `verbose` asks for the diagnostic lines that
    /// explain a wait; a surface that did not ask for them still receives none.
    ///
    /// `on_account` sees each report as it lands, with the diagnostic lines that belong
    /// to it, so a terminal can redraw while the accounts after it are still being
    /// asked.
    pub fn query(
        &self,
        accounts: &[&Account],
        live: Option<&dyn HttpClient>,
        trigger: Trigger,
        verbose: bool,
        on_account: &mut dyn FnMut(&Report, &[String]),
    ) -> Result<(Vec<Report>, bool), Error> {
        let clock = SystemClock;
        let coordinator = Coordinator::new(&self.store, &self.state, &self.locks, &clock);
        // No account to ask means no reason to resolve a verdict, which costs a request.
        let hold = if accounts.is_empty() {
            None
        } else {
            self.precondition_hold(live.is_some(), trigger)
        };
        let mut reports = Vec::with_capacity(accounts.len());
        let mut failed = false;

        for account in accounts {
            let Some(policy) = self.policy(account) else {
                return Err(Error::NoAdapter {
                    provider: account.provider.as_str().to_string(),
                    id: account.id.as_str().to_string(),
                });
            };

            // What this account owes stderr, in the order it always printed: a timeout
            // first, then the held note, then the verbose diagnostics.
            let mut lines = Vec::new();
            let mut note = None;
            let snapshot = match live {
                None => self
                    .store
                    .load(&account.id)
                    .unwrap_or_else(|| Snapshot::unrefreshed(account)),
                Some(client) => {
                    let outcome =
                        coordinator.run(account, trigger, policy, hold.as_deref(), |now| {
                            attempt(account, client, &self.secrets, now)
                        });
                    note = outcome.as_ref().ok().map(describe_outcome);

                    match outcome {
                        // Reused is a legitimate outcome: the minimum interval has not
                        // elapsed, or another process just refreshed the same account.
                        Ok(Outcome::Reused(snapshot) | Outcome::Refreshed(snapshot)) => snapshot,
                        // A hold wrote its snapshot already: the report shows what is on
                        // disk, numbers and observation time included, and the explicit
                        // run's "not Ok means failed" rule turns it into exit 1.
                        Ok(Outcome::Held { .. }) => self
                            .store
                            .load(&account.id)
                            .unwrap_or_else(|| Snapshot::unrefreshed(account)),
                        Ok(Outcome::TimedOut(previous)) => {
                            if trigger == Trigger::Explicit {
                                lines.push(format!(
                                    "error: timed out waiting for another quorgi refresh of {}; nothing written",
                                    account.id
                                ));
                                failed = true;
                            }
                            lines.extend(self.held_note(verbose, account));
                            if trigger == Trigger::Explicit {
                                previous.unwrap_or_else(|| Snapshot::unrefreshed(account))
                            } else {
                                busy(account, previous)
                            }
                        }
                        Err(error) => {
                            return Err(Error::Refresh {
                                id: account.id.as_str().to_string(),
                                message: error.to_string(),
                            });
                        }
                    }
                }
            };

            lines.extend(diagnostic_lines(verbose, account, note, &snapshot));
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

    /// The accounts a surface should start a refresh for, in the order it listed them.
    ///
    /// Only accounts the surface shows are considered. [`trigger::pending`] drops fresh
    /// data, the accounts this build has no adapter for, and any account listed twice.
    /// On top of that, nothing is returned while another process holds the account
    /// lock: the lock *is* the in-flight marker (C28), and its holder is already doing
    /// the work.
    ///
    /// The decision is here and the spawn is not: which program starts the child is a
    /// surface's own business, and an MCP server, which is not the CLI, must not inherit
    /// the CLI's answer.
    pub fn pending_refreshes<'a>(
        &self,
        accounts: &[&'a Account],
        snapshots: &'a [Option<Snapshot>],
        now: Timestamp,
    ) -> Vec<&'a Account> {
        let candidates: Vec<trigger::Candidate<'_>> = accounts
            .iter()
            .zip(snapshots)
            .map(|(account, snapshot)| trigger::Candidate {
                account,
                snapshot: snapshot.as_ref(),
                policy: self.policy(account),
            })
            .collect();

        trigger::pending(&candidates, now)
            .into_iter()
            .filter(|account| AccountLock::held_since(&self.locks, &account.id).is_none())
            .collect()
    }

    /// Says when the holder of a contended lock started, so `--verbose` explains a wait.
    ///
    /// The lock file records the moment for exactly this: a timeout is silent about why
    /// it lasted as long as it did.
    fn held_note(&self, verbose: bool, account: &Account) -> Vec<String> {
        if !verbose {
            return Vec::new();
        }
        AccountLock::held_since(&self.locks, &account.id)
            .map(|since| vec![format!("diag: {}: refreshing since {since}", account.id)])
            .unwrap_or_default()
    }

    /// The reason this invocation is held, or `None` when every account may be asked.
    ///
    /// Resolved once, before the per-account loop: the precondition is global and
    /// answering it costs a request, so one verdict serves every account of this run.
    /// A cached read resolves nothing — it asks no provider, so there is no condition
    /// to check and nothing that could be held.
    fn precondition_hold(&self, live: bool, trigger: Trigger) -> Option<String> {
        if !live {
            return None;
        }
        let config = self.config.precondition.as_ref()?;

        let public_ip = config
            .public_ip
            .as_ref()
            .and_then(|condition| self.public_ip(condition, trigger));

        match precondition::evaluate(Some(config), &Facts { public_ip }) {
            Verdict::Pass => None,
            Verdict::Hold { reason } => Some(reason),
        }
    }

    /// The public address to judge the precondition by: the shared memo while it is
    /// young, otherwise one echo request that also writes the memo.
    ///
    /// The memo lives in the coordination state, so the tab bar's child processes and
    /// the pane's worker share one answer for a minute instead of each asking. An
    /// explicit trigger ignores it, because a person retrying right after the network
    /// changed must not be told the old story — and if that fresh request fails, the
    /// hold stands rather than falling back to the remembered answer, which is the same
    /// fail-closed rule as an address nobody could determine.
    fn public_ip(&self, condition: &PublicIpConfig, trigger: Trigger) -> Option<IpAddr> {
        let now = SystemClock.now();
        if trigger != Trigger::Explicit
            && let Some(address) = self.state.load().fresh_public_ip(now)
        {
            return Some(address);
        }

        let client = pubip::client().ok()?;
        let address = pubip::public_ip(&client, condition.endpoint.as_deref()).ok()?;

        // A memo that cannot be written costs one echo request on the next invocation;
        // it is never a reason to hold or fail this one.
        let _ =
            self.state
                .record_public_ip(address, SystemClock.now(), REFRESH_TIMEOUT, &SystemClock);

        Some(address)
    }
}

/// One refresh attempt: resolve the credential, then let the adapter fetch.
///
/// The credential is resolved in core, so the adapter is handed a token and never
/// learns where it came from. A resolution failure is an attempt that produced no
/// data; the coordinator turns it into a snapshot without erasing the last one.
///
/// A provider whose source owns its own login says so in the registry, and then a
/// credential that cannot be resolved is no failure at all: Antigravity in command mode
/// asks its own CLI, which refreshes the token itself, so an hourly expiry must not stop
/// the refresh that would renew it. The adapter still decides what a missing token means
/// for the mode it was configured with.
fn attempt(
    account: &Account,
    http: &dyn HttpClient,
    secrets: &Path,
    now: Timestamp,
) -> Result<Observation, Failure> {
    let credential = match credential::resolve(&account.credential, secrets, now) {
        Ok(credential) => credential,
        Err(_) if credential_need(account.provider.as_str()) == CredentialNeed::Optional => {
            ResolvedCredential {
                access_token: None,
                account_id: None,
                expires_at: None,
            }
        }
        Err(failure) => return Err(failure),
    };
    let context = FetchContext {
        http,
        now,
        credential: &credential,
    };
    fetch(account, &context)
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
        Outcome::Held { .. } => "held by a precondition; no request",
    }
}

/// The diagnostic lines one account owes `--verbose`, redacted. Returned rather than
/// printed: a streamed report keeps them off the screen until its frame is final, where
/// they cannot cut a redraw in half.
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
