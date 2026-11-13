//! One snapshot per account, stored as JSON.
//!
//! Writes go to a temporary file in the same directory and are renamed into place,
//! so a reader never sees half a document. A snapshot that cannot be read or parsed
//! is treated as absent: a corrupt cache must not stop quorgi from running.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::domain::{AccountId, Snapshot};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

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
        fs::create_dir_all(&self.dir)?;

        let target = self.path(&snapshot.account);
        let temp = self.dir.join(format!(
            ".{}.json.tmp.{}.{}",
            snapshot.account.as_str(),
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        ));

        let bytes = serde_json::to_vec(snapshot).map_err(io::Error::other)?;

        // Close the file before renaming: the rename must not race the flush.
        {
            let mut file = fs::File::create(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }

        if let Err(error) = fs::rename(&temp, &target) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }

        Ok(())
    }
}
