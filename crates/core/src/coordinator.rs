//! Deciding whether a refresh may run, and running it exactly once.
//!
//! A refresh is the unit of coordination: it may contain one or two HTTP requests,
//! and the lock and the interval both apply to the whole of it. Callers hand in a
//! closure that performs the refresh; this module owns the ordering of "read state,
//! take lock, re-check state, refresh, record attempt".
//!
//! The closure returns provider data or a failure, never a snapshot: merging with the
//! previous snapshot belongs here, because "on success replace the values, on failure
//! keep them and their observation time" is a rule about stored history, not about a
//! provider. An adapter that knew about earlier snapshots would have to reimplement it.
//!
//! Two gates stand in front of an implicit refresh, and both have to pass:
//!
//! - fresh data is reused, because the TTL has not run out;
//! - the minimum interval must have elapsed since the last attempt, because the TTL
//!   running out does not by itself make a request acceptable.
//!
//! An explicit refresh ignores backoff (the user asked for this), but still respects
//! the minimum interval, so a held-down key cannot turn into a request storm.
//!
//! A precondition verdict arrives with the call: when it says hold, the refresh stops
//! before the account lock is touched, because nothing will be requested and there is
//! nothing to serialise. The hold is checked after the TTL and the gates, so fresh data
//! is never replaced by a hold, and an explicit trigger does not bypass it.

use std::io;
use std::path::Path;
use std::time::Duration;

use jiff::Timestamp;

use crate::clock::Clock;
use crate::domain::{Account, Failure, Observation, Snapshot, Status};
use crate::freshness::Freshness;
use crate::lock::AccountLock;
use crate::normalise;
use crate::state::{CoordinationState, StateStore};
use crate::store::SnapshotStore;

/// How long either command waits for another process's refresh before giving up.
pub const REFRESH_TIMEOUT: Duration = Duration::from_secs(8);

/// What asked for the refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// `get`, the tab bar and opening the pane: refresh only when the data is old
    /// enough and the interval and backoff allow it.
    Implicit,
    /// `refresh` and the pane's `r`: a person saying "now". A successful last attempt
    /// still holds the minimum interval; after a failure both the interval and the
    /// backoff are bypassed. Only the account lock can stop it then.
    Explicit,
}

/// The freshness and interval settings in force for one account.
///
/// The name is deliberately not `Limits`: "limit" already means a window's capacity
/// in this product, and these are scheduling settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshPolicy {
    pub min_interval_secs: u64,
    pub ttl_secs: u64,
}

impl RefreshPolicy {
    pub fn new(min_interval_secs: u64, ttl_secs: u64) -> Self {
        Self {
            min_interval_secs,
            ttl_secs,
        }
    }

    /// The age of a snapshot at `now`, in whole seconds.
    pub fn age_secs(&self, observed_at: Timestamp, now: Timestamp) -> u64 {
        Freshness::measure(Some(observed_at), now, Some(self.ttl_secs))
            .age_secs
            .unwrap_or(0)
    }

    /// Whether the observation is older than the current TTL.
    ///
    /// A snapshot that was never observed is not stale: it has no age to compare.
    pub fn is_stale(&self, observed_at: Option<Timestamp>, now: Timestamp) -> bool {
        Freshness::measure(observed_at, now, Some(self.ttl_secs)).stale
    }

    /// Whether the data is recent enough to answer without a request.
    ///
    /// The same measurement as [`Self::is_stale`]: fresh is observed and not stale.
    pub fn is_fresh(&self, snapshot: &Snapshot, now: Timestamp) -> bool {
        Freshness::measure(snapshot.observed_at, now, Some(self.ttl_secs)).is_fresh()
    }
}

/// What one coordination attempt produced.
#[derive(Debug, Clone)]
pub enum Outcome {
    /// Nothing was requested; the stored snapshot answers the command.
    Reused(Snapshot),
    /// A refresh ran and its snapshot is already on disk.
    Refreshed(Snapshot),
    /// Another process held the lock for the whole timeout. The snapshot is whatever
    /// was on disk at that moment.
    TimedOut(Option<Snapshot>),
    /// A precondition held the refresh: no provider was asked, so no attempt and no
    /// backoff were recorded. The held snapshot — the previous numbers, their
    /// observation time and the reason — is already on disk.
    Held { reason: String },
}

/// The filesystem and the clock a refresh decision reads.
pub struct Coordinator<'a> {
    store: &'a SnapshotStore,
    state: &'a StateStore,
    locks: &'a Path,
    clock: &'a dyn Clock,
    timeout: Duration,
}

impl<'a> Coordinator<'a> {
    pub fn new(
        store: &'a SnapshotStore,
        state: &'a StateStore,
        locks: &'a Path,
        clock: &'a dyn Clock,
    ) -> Self {
        Self {
            store,
            state,
            locks,
            clock,
            timeout: REFRESH_TIMEOUT,
        }
    }

    /// Decides whether to refresh `account`, and performs at most one refresh.
    ///
    /// `refresh` is called inside the account lock and before any file is updated. It
    /// returns what the provider gave or why it gave nothing; this method turns that
    /// into the snapshot to store, merging with the previous one on failure.
    ///
    /// `hold` is the precondition verdict this invocation already resolved: `Some`
    /// reason stops the refresh with [`Outcome::Held`] before the account lock is
    /// taken. It is checked after the TTL and the gates, so fresh data is reused
    /// untouched, and an explicit trigger does not bypass it — a person asking "now"
    /// still cannot query from the wrong network.
    pub fn run<F>(
        &self,
        account: &Account,
        trigger: Trigger,
        policy: RefreshPolicy,
        hold: Option<&str>,
        refresh: F,
    ) -> io::Result<Outcome>
    where
        F: FnOnce(Timestamp) -> Result<Observation, Failure>,
    {
        let now = self.clock.now();
        let previous = self.previous(account);

        if trigger == Trigger::Implicit && policy.is_fresh(&previous, now) {
            return Ok(Outcome::Reused(previous));
        }

        if !gates_open(&self.state.load(), account, trigger, policy, now) {
            return Ok(Outcome::Reused(previous));
        }

        if let Some(reason) = hold {
            return self.hold(account, reason);
        }

        let Some(lock) = AccountLock::acquire(self.locks, &account.id, self.timeout, self.clock)?
        else {
            // Reload: whatever the other process wrote in the meantime is the answer.
            return Ok(Outcome::TimedOut(self.store.load(&account.id)));
        };

        // The world may have changed while this process waited for the lock. Both
        // gates are checked again, now that nobody else can move underneath.
        let now = self.clock.now();
        let previous = self.previous(account);
        let state = self.state.load();

        if !gates_open(&state, account, trigger, policy, now) {
            return Ok(Outcome::Reused(previous));
        }
        if trigger == Trigger::Implicit && policy.is_fresh(&previous, now) {
            return Ok(Outcome::Reused(previous));
        }

        let refreshed = match refresh(now) {
            Ok(mut observation) => {
                // One place makes the primary-window rule true for every provider.
                normalise::ensure_primary(&mut observation.windows);
                Snapshot::observed(account, now, observation)
            }
            Err(failure) => Snapshot::failed(&previous, failure),
        };
        self.store.save(&refreshed)?;

        // The attempt is recorded by merging this account's entry into a fresh read
        // of the shared map. The state lock is held for that one read and write, so a
        // concurrent refresh of another account cannot be rolled back here.
        self.state
            .locked_update(&account.id, self.timeout, self.clock, |entry| {
                if refreshed.status == Status::Ok {
                    entry.record_success(now);
                } else {
                    entry.record_failure(now);
                }
            })?;

        // Keep the lock until both the snapshot and the attempt record are in place.
        drop(lock);

        Ok(Outcome::Refreshed(refreshed))
    }

    /// The snapshot on disk, or the shape of an account that was never refreshed.
    fn previous(&self, account: &Account) -> Snapshot {
        self.store
            .load(&account.id)
            .unwrap_or_else(|| Snapshot::unrefreshed(account))
    }

    /// Writes the held snapshot and reports the reason.
    ///
    /// No lock is taken: a hold issues no request, so no account is contended, and the
    /// reason is the same one every process resolving it now holds. The previous
    /// snapshot is read again here so the numbers kept are the ones on disk now, not
    /// the ones read before the gates. Nothing is recorded in the coordination state,
    /// which is what leaves the next due refresh free to try again.
    fn hold(&self, account: &Account, reason: &str) -> io::Result<Outcome> {
        self.store
            .save(&Snapshot::held(&self.previous(account), reason))?;

        Ok(Outcome::Held {
            reason: reason.to_string(),
        })
    }
}

/// Whether an explicit refresh for this account would reach the provider now.
///
/// The same rule [`Coordinator::run`] applies to a [`Trigger::Explicit`], in one
/// place: a failed last attempt lets the person retry at once, a successful one holds
/// the minimum interval. The pane asks this before it offers the key, so a label that
/// says "refresh" cannot promise a request the gate would refuse.
///
/// After a failure, a person asking again is asking "did my fix work": waiting out the
/// interval (ten minutes for NewAPI) to find out is the wrong trade, so a failed last
/// attempt lets an explicit refresh through. After a success the interval still holds,
/// which is what keeps two people refreshing from doubling the load. The lock still
/// serialises both cases.
pub fn explicit_allowed(
    state: &CoordinationState,
    account: &Account,
    policy: RefreshPolicy,
    now: Timestamp,
) -> bool {
    match state.get(&account.id) {
        Some(recorded) => {
            recorded.last_failure_at.is_some()
                || recorded.interval_elapsed(now, policy.min_interval_secs)
        }
        None => true,
    }
}

/// Whether both the interval and (for implicit refreshes) the backoff allow a request.
fn gates_open(
    state: &CoordinationState,
    account: &Account,
    trigger: Trigger,
    policy: RefreshPolicy,
    now: Timestamp,
) -> bool {
    if trigger == Trigger::Explicit {
        return explicit_allowed(state, account, policy, now);
    }

    let Some(recorded) = state.get(&account.id) else {
        return true;
    };

    if !recorded.interval_elapsed(now, policy.min_interval_secs) {
        return false;
    }
    if recorded.is_backing_off(now) {
        return false;
    }

    true
}

#[cfg(test)]
mod tests {
    use super::RefreshPolicy;
    use super::explicit_allowed;
    use crate::domain::{Account, AccountId, CredentialKind, CredentialRef, ProviderId};
    use crate::state::CoordinationState;
    use jiff::Timestamp;
    use toml_edit::Table;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(1_794_528_000 + seconds).expect("timestamp")
    }

    fn account() -> Account {
        Account {
            id: AccountId::new("work"),
            provider: ProviderId::new("codex"),
            label: "work".to_string(),
            credential: CredentialRef {
                kind: CredentialKind::None,
                name: None,
            },
            options: Table::new(),
            enabled: true,
        }
    }

    #[test]
    fn an_explicit_refresh_after_a_success_waits_for_the_interval() {
        let account = account();
        let policy = RefreshPolicy::new(60, 300);
        let mut state = CoordinationState::default();
        state.entry(&account.id).record_success(at(0));

        assert!(
            !explicit_allowed(&state, &account, policy, at(59)),
            "the pane must not offer a key the gate would refuse"
        );
        assert!(explicit_allowed(&state, &account, policy, at(60)));
    }

    #[test]
    fn an_explicit_refresh_after_a_failure_does_not_wait() {
        let account = account();
        let policy = RefreshPolicy::new(600, 300);
        let mut state = CoordinationState::default();
        state.entry(&account.id).record_failure(at(0));

        assert!(
            explicit_allowed(&state, &account, policy, at(1)),
            "a person asking again is asking whether the fix worked"
        );
    }

    #[test]
    fn an_account_that_was_never_attempted_is_allowed() {
        let policy = RefreshPolicy::new(600, 300);

        assert!(explicit_allowed(
            &CoordinationState::default(),
            &account(),
            policy,
            at(0)
        ));
    }

    #[test]
    fn staleness_starts_only_after_the_ttl_has_fully_elapsed() {
        let policy = RefreshPolicy::new(60, 300);

        assert!(!policy.is_stale(Some(at(0)), at(299)));
        assert!(
            !policy.is_stale(Some(at(0)), at(300)),
            "the boundary is not stale"
        );
        assert!(policy.is_stale(Some(at(0)), at(301)));
    }

    #[test]
    fn a_snapshot_that_was_never_observed_has_no_staleness() {
        let policy = RefreshPolicy::new(60, 300);

        assert!(!policy.is_stale(None, at(10_000)));
    }

    #[test]
    fn a_clock_that_moves_backwards_does_not_produce_an_impossible_age() {
        let policy = RefreshPolicy::new(60, 300);

        assert_eq!(policy.age_secs(at(100), at(0)), 0);
        assert!(!policy.is_stale(Some(at(100)), at(0)));
    }
}
