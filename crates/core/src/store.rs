//! One snapshot per account, stored as JSON.
//!
//! Writes go to a temporary file in the same directory and are renamed into place,
//! so a reader never sees half a document. A snapshot that cannot be read or parsed
//! is treated as absent: a corrupt cache must not stop quorgi from running.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::atomic;
use crate::domain::{AccountId, Snapshot};

/// What one account's snapshot file holds, including the ways it can be unusable.
///
/// [`SnapshotStore::load`] flattens all of these to "no snapshot": a corrupt cache
/// must not stop quorgi from running. A diagnosis reports the difference, because
/// "nothing was ever fetched" and "the file is damaged" call for different actions.
#[derive(Debug)]
pub enum StoredSnapshot {
    Absent,
    Unreadable(String),
    Corrupt,
    Loaded(Box<Snapshot>),
}

#[derive(Debug, Clone)]
pub struct SnapshotStore {
    dir: PathBuf,
}

impl SnapshotStore {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The file one account's snapshot lives in.
    pub fn path(&self, account: &AccountId) -> PathBuf {
        self.dir.join(format!("{}.json", account.as_str()))
    }

    /// The file as it is, keeping the difference between missing and damaged.
    pub fn inspect(&self, account: &AccountId) -> StoredSnapshot {
        let text = match fs::read_to_string(self.path(account)) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return StoredSnapshot::Absent;
            }
            Err(error) => return StoredSnapshot::Unreadable(error.kind().to_string()),
        };

        match serde_json::from_str::<Snapshot>(&text) {
            // A file named after one account that holds another's record is not this
            // account's snapshot: it is as unusable as a corrupt one.
            Ok(snapshot) if snapshot.account == *account => {
                StoredSnapshot::Loaded(Box::new(snapshot))
            }
            Ok(_) | Err(_) => StoredSnapshot::Corrupt,
        }
    }

    /// The last good snapshot, or `None` when the file is missing or unusable.
    pub fn load(&self, account: &AccountId) -> Option<Snapshot> {
        match self.inspect(account) {
            StoredSnapshot::Loaded(snapshot) => Some(*snapshot),
            StoredSnapshot::Absent | StoredSnapshot::Unreadable(_) | StoredSnapshot::Corrupt => {
                None
            }
        }
    }

    /// Writes a snapshot atomically. The file either keeps its old content or holds
    /// the complete new document; there is no moment at which it is truncated.
    pub fn save(&self, snapshot: &Snapshot) -> io::Result<()> {
        let bytes = serde_json::to_vec(snapshot).map_err(io::Error::other)?;
        atomic::write(
            &self.dir,
            &format!("{}.json", snapshot.account.as_str()),
            &bytes,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{SnapshotStore, StoredSnapshot};
    use crate::domain::{Account, AccountId, CredentialKind, CredentialRef, ProviderId, Snapshot};
    use toml_edit::Table;

    fn account(id: &str) -> Account {
        Account {
            id: AccountId::new(id),
            provider: ProviderId::new("codex"),
            label: id.to_string(),
            credential: CredentialRef {
                kind: CredentialKind::None,
                name: None,
            },
            options: Table::new(),
            enabled: true,
        }
    }

    #[test]
    fn inspection_keeps_absent_damaged_and_loaded_apart() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let store = SnapshotStore::new(home.path());
        let codex = account("codex-work");

        assert!(matches!(store.inspect(&codex.id), StoredSnapshot::Absent));

        std::fs::write(store.path(&codex.id), "{").expect("write a broken snapshot");
        assert!(matches!(store.inspect(&codex.id), StoredSnapshot::Corrupt));
        assert!(store.load(&codex.id).is_none(), "load still tolerates it");

        store
            .save(&Snapshot::unrefreshed(&codex))
            .expect("write a snapshot");
        assert!(matches!(
            store.inspect(&codex.id),
            StoredSnapshot::Loaded(_)
        ));
        assert!(store.load(&codex.id).is_some());
    }

    #[test]
    fn a_file_holding_another_accounts_record_is_not_this_accounts_snapshot() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let store = SnapshotStore::new(home.path());
        let codex = account("codex-work");
        let foreign = Snapshot::unrefreshed(&account("codex-home"));

        std::fs::write(
            store.path(&codex.id),
            serde_json::to_vec(&foreign).expect("serialise"),
        )
        .expect("write a foreign snapshot");

        assert!(matches!(store.inspect(&codex.id), StoredSnapshot::Corrupt));
        assert!(store.load(&codex.id).is_none());
    }
}
