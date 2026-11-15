//! Cross-process request coordination state.
//!
//! `state.json` records, per account, when a refresh was last attempted, how many
//! attempts in a row have failed, and when the most recent failure happened. The
//! next allowed attempt is derived from those last two. It lives next to the lock
//! files rather than next to the snapshots because it describes attempts, not
//! observations.
//!
//! Missing and unreadable state are both treated as empty: a damaged state file must
//! cost one extra refresh, never a failure.
//!
//! One file holds every account's record, so every writer merges instead of replacing
//! it. [`StateStore::locked_update`] takes a short lock on a sibling `state.lock`,
//! re-reads the file under that lock, replaces only the calling account's record, and
//! writes the merged map atomically. The lock covers one file read and one file write,
//! never a provider request: refreshes of different accounts stay concurrent, and one
//! account's bookkeeping never waits for another account's request.
//!
//! Lock order is strictly account, then state. Callers hold the account's refresh lock
//! before they reach the state lock, and nothing takes an account lock while holding
//! the state lock. Without the merge, a process holding a copy of the map from before
//! its request would roll back a record another process wrote in the meantime — and a
//! clobbered failure record would make that account look eligible again on the next
//! tick, not merely cost one redundant refresh.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::atomic;
use crate::clock::Clock;
use crate::domain::AccountId;
use crate::lock::FileLock;

/// The first retry after a failure, and the multiple each further failure applies.
const BACKOFF_BASE_SECS: u64 = 60;
/// Backoff stops growing here; repeated failures settle at one attempt per half hour.
const BACKOFF_CAP_SECS: u64 = 1_800;

/// What one account's coordination record says.
///
/// The next allowed attempt is not stored: it is `last_failure_at` plus the wait for
/// `backoff_level`. Storing both the level and the derived moment would let the two
/// disagree, and an old-shaped file that lacks `last_failure_at` simply has no
/// backoff scheduled.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountState {
    /// When a refresh was last attempted, successful or not.
    #[serde(default)]
    pub last_attempt_at: Option<Timestamp>,
    /// Consecutive failures; zero after a success.
    #[serde(default)]
    pub backoff_level: u32,
    /// When the most recent failure happened; absent before the first failure.
    #[serde(default)]
    pub last_failure_at: Option<Timestamp>,
}

impl AccountState {
    /// Records a successful refresh: the backoff is cancelled, not merely paused.
    pub fn record_success(&mut self, at: Timestamp) {
        self.last_attempt_at = Some(at);
        self.backoff_level = 0;
        self.last_failure_at = None;
    }

    /// Records a failed refresh and schedules the next implicit attempt.
    ///
    /// The first failure waits one minute, every further failure doubles the wait,
    /// and nothing waits longer than half an hour.
    pub fn record_failure(&mut self, at: Timestamp) {
        self.last_attempt_at = Some(at);
        self.backoff_level = self.backoff_level.saturating_add(1);
        self.last_failure_at = Some(at);
    }

    /// When an implicit refresh becomes allowed again, derived from the failure.
    pub fn next_attempt_at(&self) -> Option<Timestamp> {
        let failed_at = self.last_failure_at?;
        let wait = backoff_secs(self.backoff_level);
        Timestamp::from_second(failed_at.as_second().saturating_add(wait as i64)).ok()
    }

    /// Whether an implicit refresh is still blocked by a previous failure.
    pub fn is_backing_off(&self, now: Timestamp) -> bool {
        self.next_attempt_at().is_some_and(|next| now < next)
    }

    /// Whether the minimum interval has elapsed since the last attempt.
    pub fn interval_elapsed(&self, now: Timestamp, min_interval_secs: u64) -> bool {
        match self.last_attempt_at {
            Some(last) => {
                let elapsed = now.as_second().saturating_sub(last.as_second());
                elapsed >= min_interval_secs as i64
            }
            None => true,
        }
    }
}

/// The wait after the `level`th consecutive failure, in seconds.
pub fn backoff_secs(level: u32) -> u64 {
    if level == 0 {
        return 0;
    }
    let doublings = (level - 1).min(31);
    BACKOFF_BASE_SECS
        .saturating_mul(1u64 << doublings)
        .min(BACKOFF_CAP_SECS)
}

/// Every account's coordination record, keyed by account id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CoordinationState {
    accounts: BTreeMap<AccountId, AccountState>,
}

impl CoordinationState {
    pub fn get(&self, account: &AccountId) -> Option<&AccountState> {
        self.accounts.get(account)
    }

    /// The record for one account, created empty on first use.
    pub fn entry(&mut self, account: &AccountId) -> &mut AccountState {
        self.accounts.entry(account.clone()).or_default()
    }
}

/// What `state.json` holds, including the two ways it can hold nothing usable.
///
/// [`StateStore::load`] deliberately cannot tell these apart: scheduling only cares
/// that the file is unusable. A diagnosis does care which it is, so the same read is
/// exposed with the distinction kept.
#[derive(Debug)]
pub enum StoredState {
    /// No file yet: nothing has been attempted.
    Absent,
    /// The file is there but cannot be read, with the operating system's reason.
    Unreadable(String),
    /// The file is readable but is not a state document.
    Corrupt,
    Loaded(CoordinationState),
}

/// `state.json`, read leniently and written atomically.
#[derive(Debug, Clone)]
pub struct StateStore {
    path: PathBuf,
}

impl StateStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The lock file that serialises read-merge-write of `state.json`.
    ///
    /// A sibling of the state file, never the state file itself: every save replaces
    /// `state.json` by rename, and a lock held on the replaced inode would guard
    /// nothing.
    pub fn lock_path(&self) -> PathBuf {
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        let stem = self
            .path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| "state".to_string());

        dir.join(format!("{stem}.lock"))
    }

    /// The file as it is, keeping the difference between missing and damaged.
    pub fn inspect(&self) -> StoredState {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return StoredState::Absent,
            Err(error) => return StoredState::Unreadable(error.kind().to_string()),
        };

        match serde_json::from_str(&text) {
            Ok(state) => StoredState::Loaded(state),
            Err(_) => StoredState::Corrupt,
        }
    }

    /// The recorded state, or an empty one when the file is missing or unusable.
    pub fn load(&self) -> CoordinationState {
        match self.inspect() {
            StoredState::Loaded(state) => state,
            StoredState::Absent | StoredState::Unreadable(_) | StoredState::Corrupt => {
                CoordinationState::default()
            }
        }
    }

    pub fn save(&self, state: &CoordinationState) -> io::Result<()> {
        let bytes = serde_json::to_vec_pretty(state).map_err(io::Error::other)?;
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        let name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "state file name"))?;
        atomic::write(dir, name, &bytes)
    }

    /// Applies `update` to one account's record, merged with what is on disk.
    ///
    /// The state lock is taken first, and the file is re-read only after it is held,
    /// so a record another process wrote for another account in the meantime survives
    /// this write. Callers already hold the account's refresh lock; the order is
    /// account then state, and nothing here calls back into the coordinator.
    ///
    /// A lock that stays busy for the whole timeout is an error, never an unlocked
    /// save: writing without the lock is exactly the lost update this exists to stop.
    pub fn locked_update(
        &self,
        account: &AccountId,
        timeout: Duration,
        clock: &dyn Clock,
        update: impl FnOnce(&mut AccountState),
    ) -> io::Result<()> {
        let lock_path = self.lock_path();
        let Some(lock) = FileLock::acquire(&lock_path, timeout, clock)? else {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "state lock {} stayed held for {timeout:?}; nothing written",
                    lock_path.display()
                ),
            ));
        };

        let mut state = self.load();
        update(state.entry(account));
        self.save(&state)?;
        drop(lock);

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{CoordinationState, StateStore, backoff_secs};

    #[test]
    fn backoff_starts_at_a_minute_doubles_and_stops_at_thirty_minutes() {
        let waits: Vec<u64> = (1..=8).map(backoff_secs).collect();

        assert_eq!(waits, [60, 120, 240, 480, 960, 1_800, 1_800, 1_800]);
    }

    #[test]
    fn a_missing_state_file_is_empty() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let store = StateStore::new(home.path().join("state.json"));

        assert_eq!(store.load(), CoordinationState::default());
    }

    #[test]
    fn a_corrupt_state_file_is_empty_not_fatal() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let path = home.path().join("state.json");
        std::fs::write(&path, "{\"codex-work\":").expect("write corrupt state");
        let store = StateStore::new(&path);

        assert_eq!(store.load(), CoordinationState::default());
    }

    #[test]
    fn an_old_shaped_record_loads_with_absent_fields_empty() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let path = home.path().join("state.json");
        // The previous shape stored the derived `next_attempt_at`; the new one does
        // not. Loading it must not fail, and the missing failure time is just absent.
        std::fs::write(
            &path,
            r#"{"codex-work":{"last_attempt_at":"2026-11-13T00:00:00Z","backoff_level":2,"next_attempt_at":"2026-11-13T00:02:00Z"}}"#,
        )
        .expect("write old state");
        let store = StateStore::new(&path);

        let state = store.load();
        let account = crate::domain::AccountId::new("codex-work");
        let recorded = state.get(&account).expect("the account survives");
        assert_eq!(recorded.backoff_level, 2);
        assert_eq!(recorded.last_failure_at, None, "the old field is absent");
        assert_eq!(recorded.next_attempt_at(), None);
    }

    #[test]
    fn state_round_trips_through_disk() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let store = StateStore::new(home.path().join("state.json"));
        let account = crate::domain::AccountId::new("codex-work");
        let at = "2026-11-13T00:00:00Z".parse().expect("timestamp");

        let mut state = CoordinationState::default();
        state.entry(&account).record_failure(at);
        store.save(&state).expect("save");

        assert_eq!(store.load(), state);
        let recorded = store.load();
        let entry = recorded.get(&account).expect("recorded account");
        assert_eq!(entry.backoff_level, 1);
        assert_eq!(entry.last_failure_at, Some(at));
        assert_eq!(
            entry.next_attempt_at(),
            Some("2026-11-13T00:01:00Z".parse().expect("next attempt"))
        );
    }

    #[test]
    fn inspection_keeps_missing_and_damaged_apart() {
        use super::StoredState;

        let home = tempfile::TempDir::new().expect("temp dir");
        let store = StateStore::new(home.path().join("state.json"));
        assert!(matches!(store.inspect(), StoredState::Absent));

        std::fs::write(store.path(), "{\"codex-work\":").expect("write corrupt state");
        assert!(matches!(store.inspect(), StoredState::Corrupt));

        store
            .save(&CoordinationState::default())
            .expect("write empty state");
        assert!(matches!(store.inspect(), StoredState::Loaded(_)));
    }

    #[test]
    fn a_locked_update_keeps_the_other_accounts_record_untouched() {
        use crate::clock::SystemClock;
        use crate::domain::AccountId;
        use std::time::Duration;

        let home = tempfile::TempDir::new().expect("temp dir");
        let path = home.path().join("state.json");
        let store = StateStore::new(&path);
        let updated = AccountId::new("codex-one");
        let other = AccountId::new("codex-two");
        let seeded: jiff::Timestamp = "2026-11-13T00:00:00Z".parse().expect("timestamp");
        let refreshed: jiff::Timestamp = "2026-11-13T00:10:00Z".parse().expect("timestamp");

        let mut state = CoordinationState::default();
        state.entry(&updated).record_failure(seeded);
        state.entry(&other).record_failure(seeded);
        store.save(&state).expect("seed both accounts");

        let before = read_json(&path);
        let other_before = serde_json::to_string(&before["codex-two"]).expect("record bytes");

        store
            .locked_update(&updated, Duration::from_secs(8), &SystemClock, |entry| {
                entry.record_success(refreshed)
            })
            .expect("locked update");

        let after = read_json(&path);
        assert_eq!(
            serde_json::to_string(&after["codex-two"]).expect("record bytes"),
            other_before,
            "the account this update did not touch is byte for byte the same"
        );
        assert_ne!(after["codex-one"], before["codex-one"], "the entry changed");
        assert_eq!(
            after["codex-one"]["last_attempt_at"],
            refreshed.to_string(),
            "the update saw the moment it was given"
        );
        assert_eq!(after["codex-one"]["backoff_level"], 0);
        assert_eq!(
            after["codex-two"]["backoff_level"], 1,
            "the other account's failure is not merged away"
        );
        assert_eq!(after["codex-two"]["last_failure_at"], seeded.to_string());
    }

    #[test]
    fn a_locked_update_creates_a_missing_state_file_with_only_that_account() {
        use crate::clock::SystemClock;
        use crate::domain::AccountId;
        use std::time::Duration;

        let home = tempfile::TempDir::new().expect("temp dir");
        let path = home.path().join("state.json");
        let store = StateStore::new(&path);
        let account = AccountId::new("codex-never");
        let failed_at: jiff::Timestamp = "2026-11-13T00:00:00Z".parse().expect("timestamp");

        store
            .locked_update(&account, Duration::from_secs(8), &SystemClock, |entry| {
                entry.record_failure(failed_at)
            })
            .expect("locked update creates the file");

        let recorded = store.load();
        let entry = recorded.get(&account).expect("the updated account");
        assert_eq!(entry.backoff_level, 1);
        assert_eq!(entry.last_failure_at, Some(failed_at));

        let raw = read_json(&path);
        assert_eq!(
            raw.as_object().map(serde_json::Map::len),
            Some(1),
            "no other account appeared: {raw}"
        );
        assert_eq!(raw["codex-never"]["last_attempt_at"], failed_at.to_string());
    }

    #[test]
    fn a_state_lock_that_stays_held_fails_instead_of_writing_unlocked() {
        use crate::clock::SystemClock;
        use crate::domain::AccountId;
        use crate::lock::FileLock;
        use std::time::Duration;

        let home = tempfile::TempDir::new().expect("temp dir");
        let path = home.path().join("state.json");
        let store = StateStore::new(&path);
        let account = AccountId::new("codex-work");
        let seeded: jiff::Timestamp = "2026-11-13T00:00:00Z".parse().expect("timestamp");

        let mut state = CoordinationState::default();
        state.entry(&account).record_success(seeded);
        store.save(&state).expect("seed");
        let before = std::fs::read(&path).expect("state bytes");

        let _held = FileLock::acquire(&store.lock_path(), Duration::ZERO, &SystemClock)
            .expect("acquire the state lock")
            .expect("nothing else holds it");

        let error = store
            .locked_update(
                &account,
                Duration::from_millis(100),
                &SystemClock,
                |entry| entry.record_failure(seeded),
            )
            .expect_err("a busy state lock must not be ignored");

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut, "{error}");
        assert!(
            error.to_string().contains("state lock"),
            "the error names the lock: {error}"
        );
        assert_eq!(
            std::fs::read(&path).expect("state bytes"),
            before,
            "nothing was written without the lock"
        );
    }

    /// The state file as JSON, so a test can compare what was written for one account.
    fn read_json(path: &std::path::Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).expect("state file"))
            .expect("parseable state")
    }
}
