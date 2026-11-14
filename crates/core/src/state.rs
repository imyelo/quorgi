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
//! Updates are last-writer-wins. Two processes refreshing two different accounts at
//! the same instant can each write the whole map, and one of the two records is then
//! a version behind. That is deliberate: the state is scheduling advice, and a lost
//! update costs at most one redundant refresh, while serialising every update behind
//! a second lock would make one account's refresh wait for another's bookkeeping.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::atomic;
use crate::domain::AccountId;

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
}
