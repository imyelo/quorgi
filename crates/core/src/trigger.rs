//! The one implicit query: a stale line refreshes itself out of band.
//!
//! Herdr calls `quorgi tabbar` every 30 seconds, and a command that only reads files
//! would keep printing the same numbers until someone ran `get` by hand. C1 allows
//! exactly one implicit query to fix that: when the stored snapshot is stale or was
//! never observed, the tab bar starts a *detached* copy of itself that refreshes one
//! account, and returns the stored value immediately.
//!
//! Three rules keep that child invisible to the line it was started from:
//!
//! - the parent never waits: the child is spawned and forgotten, never reaped;
//! - the child's three standard streams are `/dev/null`, so it cannot write into the
//!   parent's stdout — that one line *is* the tab bar;
//! - a failing child cannot reach the parent: it reports nothing and the parent has
//!   already chosen its exit code.
//!
//! The child is moved into its own process group. Herdr 0.9.5 runs a tab-bar command
//! as a process-group leader and SIGKILLs that group as soon as the command exits, so
//! a refresh left in the group would die before its first socket. A separate group
//! lets the one-shot refresh finish after the command returns. ADR-0002 still holds:
//! the child performs one account's one refresh and exits; it is never a poller.
//!
//! Two gates decide *whether* a child is worth starting at all:
//!
//! - the data must be stale or absent ([`pending`]), because fresh data is answered
//!   from disk and a 30-second host tick must not become a 30-second request;
//! - nobody else may hold the account lock, which is the cross-process in-flight
//!   marker (C28). That check is the caller's, because it is a file operation.
//!
//! Everything else — the minimum interval, the backoff, merging a failure into the
//! previous snapshot — stays inside the child's own coordinator call. Scheduling has
//! one owner, and the worst a gap between the two gates can cost is one child that
//! finds nothing to do.

use std::io;
use std::process::{Command, Stdio};

use jiff::Timestamp;

use crate::coordinator::RefreshPolicy;
use crate::domain::{Account, AccountId, Snapshot};

/// One account as the tab bar sees it when it decides what to refresh.
#[derive(Debug, Clone, Copy)]
pub struct Candidate<'a> {
    pub account: &'a Account,
    /// The stored snapshot, or `None` when nothing was ever written for it.
    pub snapshot: Option<&'a Snapshot>,
    /// The provider's settings; `None` when this build has no adapter for it, in
    /// which case there is nothing a child could run.
    pub policy: Option<RefreshPolicy>,
}

/// The accounts one tab bar call should try to refresh, in input order.
///
/// An account whose snapshot is stale, or that has none, is included once — never
/// twice, however often the config lists it. Fresh data and unknown providers are
/// dropped here, so the caller cannot start a process that has nothing to do.
pub fn pending<'a>(candidates: &[Candidate<'a>], now: Timestamp) -> Vec<&'a Account> {
    let mut chosen: Vec<&'a Account> = Vec::with_capacity(candidates.len());

    for candidate in candidates {
        if chosen
            .iter()
            .any(|account| account.id == candidate.account.id)
        {
            continue;
        }

        let Some(policy) = candidate.policy else {
            continue;
        };
        if candidate
            .snapshot
            .is_some_and(|snapshot| policy.is_fresh(snapshot, now))
        {
            continue;
        }

        chosen.push(candidate.account);
    }

    chosen
}

/// Starts one detached `quorgi get <account>` and returns without waiting for it.
///
/// The command is this same binary, resolved from the running process, so the child
/// reads the same config, the same `QUORGI_HOME` and the same snapshots. Its refresh
/// goes through the ordinary coordinator path: the account lock, the minimum interval
/// and the failure backoff all apply to it exactly as they apply to a hand-typed
/// `get`, which is why a failing account is not retried on every host tick.
///
/// The child gets its own process group. Herdr runs the tab bar command as a group
/// leader and kills that whole group when the command exits (`StatusCommandGuard` in
/// herdr 0.9.5), so a child left in the command's group would be killed before it
/// could reach the provider. The new group is what lets the refresh outlive the
/// command; it is still one short-lived request, not a daemon.
///
/// The spawned `Child` is dropped at once: the tab bar has already printed its line,
/// and nothing it could read from the child would change it.
pub fn spawn(account: &AccountId) -> io::Result<()> {
    let program = std::env::current_exe()?;

    let mut command = Command::new(program);
    command
        .arg("get")
        .arg(account.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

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

#[cfg(test)]
mod tests {
    use jiff::Timestamp;

    use super::{Candidate, pending};
    use crate::coordinator::RefreshPolicy;
    use crate::domain::{
        Account, AccountId, CredentialKind, CredentialRef, ProviderId, Snapshot, Status,
    };

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(1_794_528_000 + seconds).expect("timestamp")
    }

    fn account(id: &str) -> Account {
        Account {
            id: AccountId::new(id),
            provider: ProviderId::new("codex"),
            label: id.to_string(),
            credential: CredentialRef {
                kind: CredentialKind::None,
                name: None,
            },
            options: Default::default(),
            enabled: true,
        }
    }

    fn snapshot(id: &str, observed_at: Option<Timestamp>) -> Snapshot {
        Snapshot {
            account: AccountId::new(id),
            provider: ProviderId::new("codex"),
            status: Status::Ok,
            plan: None,
            windows: Vec::new(),
            balances: Vec::new(),
            unlimited: false,
            reset_cards: None,
            observed_at,
            source_time: None,
            error: None,
        }
    }

    fn ids<'a>(accounts: &[&'a Account]) -> Vec<&'a str> {
        accounts.iter().map(|account| account.id.as_str()).collect()
    }

    #[test]
    fn fresh_data_is_answered_from_disk_not_from_a_process() {
        let one = account("codex-one");
        let fresh = snapshot("codex-one", Some(at(0)));
        let candidates = [Candidate {
            account: &one,
            snapshot: Some(&fresh),
            policy: Some(RefreshPolicy::new(60, 300)),
        }];

        assert!(pending(&candidates, at(300)).is_empty());
    }

    #[test]
    fn stale_data_and_missing_data_are_worth_a_process() {
        let stale = account("codex-stale");
        let never = account("codex-never");
        let old = snapshot("codex-stale", Some(at(0)));
        let unobserved = snapshot("codex-never", None);
        let policy = Some(RefreshPolicy::new(60, 300));
        let candidates = [
            Candidate {
                account: &stale,
                snapshot: Some(&old),
                policy,
            },
            Candidate {
                account: &never,
                snapshot: Some(&unobserved),
                policy,
            },
            Candidate {
                account: &never,
                snapshot: None,
                policy,
            },
        ];

        assert_eq!(
            ids(&pending(&candidates, at(301))),
            ["codex-stale", "codex-never"]
        );
    }

    #[test]
    fn an_account_is_chosen_once_however_often_it_is_listed() {
        let one = account("codex-one");
        let old = snapshot("codex-one", Some(at(0)));
        let policy = Some(RefreshPolicy::new(60, 300));
        let candidates = [
            Candidate {
                account: &one,
                snapshot: Some(&old),
                policy,
            },
            Candidate {
                account: &one,
                snapshot: Some(&old),
                policy,
            },
            Candidate {
                account: &one,
                snapshot: Some(&old),
                policy,
            },
        ];

        assert_eq!(ids(&pending(&candidates, at(301))), ["codex-one"]);
    }

    #[test]
    fn a_provider_with_no_adapter_has_nothing_to_run() {
        let unknown = account("mystery");
        let candidates = [Candidate {
            account: &unknown,
            snapshot: None,
            policy: None,
        }];

        assert!(pending(&candidates, at(0)).is_empty());
    }

    #[test]
    fn the_order_of_the_line_is_the_order_of_the_children() {
        let first = account("codex-one");
        let second = account("codex-two");
        let old = snapshot("codex-one", Some(at(0)));
        let also_old = snapshot("codex-two", Some(at(0)));
        let policy = Some(RefreshPolicy::new(60, 300));
        let candidates = [
            Candidate {
                account: &second,
                snapshot: Some(&also_old),
                policy,
            },
            Candidate {
                account: &first,
                snapshot: Some(&old),
                policy,
            },
        ];

        assert_eq!(
            ids(&pending(&candidates, at(301))),
            ["codex-two", "codex-one"]
        );
    }
}
