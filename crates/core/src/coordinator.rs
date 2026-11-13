//! Deciding whether a refresh may run, and running it exactly once.
//!
//! A refresh is the unit of coordination: it may contain one or two HTTP requests,
//! and the lock and the interval both apply to the whole of it. Callers hand in a
//! closure that performs the refresh; this module owns the ordering of "read state,
//! take lock, re-check state, refresh, record attempt".
//!
//! Two gates stand in front of an implicit refresh, and both have to pass:
//!
//! - fresh data is reused, because the TTL has not run out;
//! - the minimum interval must have elapsed since the last attempt, because the TTL
//!   running out does not by itself make a request acceptable.
//!
//! An explicit refresh ignores backoff (the user asked for this), but still respects
//! the minimum interval, so a held-down key cannot turn into a request storm.

use std::io;
use std::path::Path;
use std::time::Duration;

use jiff::Timestamp;

use crate::clock::Clock;
use crate::domain::{Account, Snapshot, Status};
use crate::lock::AccountLock;
use crate::state::{CoordinationState, StateStore};
use crate::store::SnapshotStore;

/// How long either command waits for another process's refresh before giving up.
pub const REFRESH_TIMEOUT: Duration = Duration::from_secs(8);

/// What asked for the refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// `get`: refresh only when the data is old enough and the interval allows it.
    Implicit,
    /// `refresh`: always attempt, unless the minimum interval says otherwise.
    Explicit,
}

/// The freshness and interval settings in force for one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub min_interval_secs: u64,
    pub ttl_secs: u64,
}

impl Limits {
    pub fn new(min_interval_secs: u64, ttl_secs: u64) -> Self {
        Self {
            min_interval_secs,
            ttl_secs,
        }
    }

    /// The age of a snapshot at `now`, in whole seconds.
    pub fn age_secs(&self, observed_at: Timestamp, now: Timestamp) -> u64 {
        now.as_second()
            .saturating_sub(observed_at.as_second())
            .max(0) as u64
    }

    /// Whether the observation is older than the current TTL.
    ///
    /// A snapshot that was never observed is not stale: it has no age to compare.
    pub fn is_stale(&self, observed_at: Option<Timestamp>, now: Timestamp) -> bool {
        observed_at.is_some_and(|observed| self.age_secs(observed, now) > self.ttl_secs)
    }

    /// Whether the data is recent enough to answer without a request.
    pub fn is_fresh(&self, snapshot: &Snapshot, now: Timestamp) -> bool {
        snapshot
            .observed_at
            .is_some_and(|observed| self.age_secs(observed, now) <= self.ttl_secs)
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

    /// Replaces the wait for another process's refresh. Tests use a shorter one.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Decides whether to refresh `account`, and performs at most one refresh.
    ///
    /// `refresh` is called inside the account lock and before any file is updated;
    /// it returns the snapshot to store, whether the outcome was good or bad.
    pub fn run<F>(
        &self,
        account: &Account,
        trigger: Trigger,
        limits: Limits,
        refresh: F,
    ) -> io::Result<Outcome>
    where
        F: FnOnce(&Snapshot, Timestamp) -> Snapshot,
    {
        let now = self.clock.now();
        let previous = self.previous(account);

        if trigger == Trigger::Implicit && limits.is_fresh(&previous, now) {
            return Ok(Outcome::Reused(previous));
        }

        if !gates_open(&self.state.load(), account, trigger, limits, now) {
            return Ok(Outcome::Reused(previous));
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
        let mut state = self.state.load();

        if !gates_open(&state, account, trigger, limits, now) {
            return Ok(Outcome::Reused(previous));
        }
        if trigger == Trigger::Implicit && limits.is_fresh(&previous, now) {
            return Ok(Outcome::Reused(previous));
        }

        let refreshed = refresh(&previous, now);
        self.store.save(&refreshed)?;

        let entry = state.entry(&account.id);
        if refreshed.status == Status::Ok {
            entry.record_success(now);
        } else {
            entry.record_failure(now);
        }
        self.state.save(&state)?;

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
}

/// Whether both the interval and (for implicit refreshes) the backoff allow a request.
fn gates_open(
    state: &CoordinationState,
    account: &Account,
    trigger: Trigger,
    limits: Limits,
    now: Timestamp,
) -> bool {
    let Some(recorded) = state.get(&account.id) else {
        return true;
    };

    if !recorded.interval_elapsed(now, limits.min_interval_secs) {
        return false;
    }
    if trigger == Trigger::Implicit && recorded.is_backing_off(now) {
        return false;
    }

    true
}

#[cfg(test)]
mod tests {
    use super::Limits;
    use jiff::Timestamp;

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(1_794_528_000 + seconds).expect("timestamp")
    }

    #[test]
    fn staleness_starts_only_after_the_ttl_has_fully_elapsed() {
        let limits = Limits::new(60, 300);

        assert!(!limits.is_stale(Some(at(0)), at(299)));
        assert!(
            !limits.is_stale(Some(at(0)), at(300)),
            "the boundary is not stale"
        );
        assert!(limits.is_stale(Some(at(0)), at(301)));
    }

    #[test]
    fn a_snapshot_that_was_never_observed_has_no_staleness() {
        let limits = Limits::new(60, 300);

        assert!(!limits.is_stale(None, at(10_000)));
    }

    #[test]
    fn a_clock_that_moves_backwards_does_not_produce_an_impossible_age() {
        let limits = Limits::new(60, 300);

        assert_eq!(limits.age_secs(at(100), at(0)), 0);
        assert!(!limits.is_stale(Some(at(100)), at(0)));
    }
}
