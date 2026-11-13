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

    /// The last good snapshot, or `None` when the file is missing or unusable.
    pub fn load(&self, account: &AccountId) -> Option<Snapshot> {
        let text = fs::read_to_string(self.path(account)).ok()?;
        let snapshot: Snapshot = serde_json::from_str(&text).ok()?;
        (snapshot.account == *account).then_some(snapshot)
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
