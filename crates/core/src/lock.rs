//! Advisory `flock`s: one per account, plus one for `state.json`.
//!
//! The account lock exists to collapse concurrent refreshes of the same account into
//! one request. The state lock exists for a much shorter job: it guards the
//! read-merge-write of `state.json`, so two processes recording attempts for two
//! different accounts cannot overwrite each other's record.
//!
//! Both are advisory `flock`s on files under the state directory, so the operating
//! system releases them when the holding process exits — a crashed holder can never
//! wedge the next refresh.
//!
//! The file's content is diagnostic: it names the holding process and when it took
//! the lock. A lock whose recorded process is gone but whose OS lock somehow
//! survived is reclaimed without waiting, because waiting on a dead holder is
//! exactly the failure this file is meant to avoid.
//!
//! A lock file is never removed when its holder releases it: another process may
//! already hold the same path open, and removing it would let the next process lock a
//! different inode. Only the stale-holder path replaces a file, and it then rechecks
//! that the path still names the inode it locked.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::clock::Clock;
use crate::domain::AccountId;

/// How often a blocked contender retries the OS lock.
const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// One advisory file lock, held for as long as this value lives.
///
/// The account lock and the state lock are the same mechanism over different paths;
/// keeping one implementation is what keeps the timeouts, the stale-holder
/// reclamation and the inode check identical for both.
#[derive(Debug)]
pub(crate) struct FileLock {
    file: File,
    path: PathBuf,
}

/// What the lock file records about its holder.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Holder {
    pid: u32,
    started_at: Timestamp,
}

impl FileLock {
    /// Tries to take the lock at `path`, waiting at most `timeout`.
    ///
    /// `Ok(None)` means another live process kept the lock for the whole timeout.
    pub(crate) fn acquire(
        path: &Path,
        timeout: Duration,
        clock: &dyn Clock,
    ) -> io::Result<Option<Self>> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }

        let deadline = Instant::now() + timeout;
        let mut file = open(path)?;
        let mut reclaimed = false;

        loop {
            match file.try_lock() {
                Ok(()) => {
                    // The path may have been replaced while this process was taking
                    // its lock. Holding an unlinked file is not holding the lock, so
                    // start over on whatever the path points at now.
                    if !points_at(path, &file) {
                        let _ = file.unlock();
                        file = open(path)?;
                        continue;
                    }
                    record_holder(&mut file, clock.now())?;
                    return Ok(Some(Self {
                        file,
                        path: path.to_path_buf(),
                    }));
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) => return Err(error),
            }

            // The OS lock is still held. If the process named inside the file is
            // gone, the record is stale: replace the file so the lock can be taken
            // on a fresh inode instead of waiting out the timeout.
            if !reclaimed
                && let Some(pid) = recorded_pid(path)
                && !process_alive(pid)
            {
                reclaimed = true;
                drop(file);
                let _ = fs::remove_file(path);
                file = open(path)?;
                continue;
            }

            if Instant::now() >= deadline {
                return Ok(None);
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }

    /// The file this lock is held on.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// When the process holding the lock at `path` recorded taking it.
    ///
    /// `None` when nobody holds the lock, or when the record cannot be read. This is
    /// diagnostic only: the reported moment may be a moment old by the time it is
    /// printed, and it is never used to make a scheduling decision.
    pub(crate) fn held_since(path: &Path) -> Option<Timestamp> {
        let file = File::open(path).ok()?;

        match file.try_lock() {
            Err(TryLockError::WouldBlock) => {
                let text = fs::read_to_string(path).ok()?;
                let holder: Holder = serde_json::from_str(&text).ok()?;
                Some(holder.started_at)
            }
            Ok(()) => {
                let _ = file.unlock();
                None
            }
            Err(TryLockError::Error(_)) => None,
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// The refresh lock of one account, held for as long as this value lives.
#[derive(Debug)]
pub struct AccountLock {
    held: FileLock,
}

impl AccountLock {
    /// The directory a lock file for this account lives in.
    pub fn path_in(dir: &Path, account: &AccountId) -> PathBuf {
        dir.join(format!("{}.lock", account.as_str()))
    }

    /// Tries to take the lock, waiting at most `timeout`.
    ///
    /// `Ok(None)` means another live process kept the lock for the whole timeout.
    pub fn acquire(
        dir: &Path,
        account: &AccountId,
        timeout: Duration,
        clock: &dyn Clock,
    ) -> io::Result<Option<Self>> {
        let path = Self::path_in(dir, account);

        Ok(FileLock::acquire(&path, timeout, clock)?.map(|held| Self { held }))
    }

    /// The file this lock is held on.
    pub fn path(&self) -> &Path {
        self.held.path()
    }

    /// When the process currently holding this account's lock recorded taking it.
    ///
    /// `None` when nobody holds the lock, or when the record cannot be read. This is
    /// diagnostic only: the reported moment may be a moment old by the time it is
    /// printed, and it is never used to make a scheduling decision.
    pub fn held_since(dir: &Path, account: &AccountId) -> Option<Timestamp> {
        FileLock::held_since(&Self::path_in(dir, account))
    }
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

fn record_holder(file: &mut File, started_at: Timestamp) -> io::Result<()> {
    let holder = Holder {
        pid: std::process::id(),
        started_at,
    };
    let bytes = serde_json::to_vec(&holder).map_err(io::Error::other)?;

    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&bytes)?;
    file.flush()
}

/// Whether the file this process holds is still the file the path names.
///
/// A lock on an unlinked file protects nothing: another process can create a new file
/// at the same path and lock that instead. Comparing the inode closes that window.
#[cfg(unix)]
fn points_at(path: &Path, file: &File) -> bool {
    use std::os::unix::fs::MetadataExt;

    let (Ok(held), Ok(current)) = (file.metadata(), fs::metadata(path)) else {
        return false;
    };
    held.ino() == current.ino() && held.dev() == current.dev()
}

#[cfg(not(unix))]
fn points_at(_path: &Path, _file: &File) -> bool {
    true
}

/// The process id recorded in a lock file, when there is a readable one.
fn recorded_pid(path: &Path) -> Option<u32> {
    let text = fs::read_to_string(path).ok()?;
    let holder: Holder = serde_json::from_str(&text).ok()?;
    Some(holder.pid)
}

/// Whether a process with this id currently exists.
///
/// Signal 0 performs the permission and existence checks without delivering
/// anything. `EPERM` still means the process exists, just under another user.
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // Safety: signal 0 delivers nothing and has no side effect on the target.
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    alive || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Platforms without POSIX signals: assume the recorded holder is real.
#[cfg(not(unix))]
fn process_alive(_pid: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::{AccountLock, FileLock, process_alive};
    use std::time::{Duration, Instant};

    use crate::clock::SystemClock;
    use crate::domain::AccountId;

    #[test]
    fn a_held_lock_blocks_a_second_holder_until_it_is_released() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let account = AccountId::new("codex-work");
        let clock = SystemClock;

        let first = AccountLock::acquire(home.path(), &account, Duration::from_millis(0), &clock)
            .expect("acquire")
            .expect("first holder");

        let blocked =
            AccountLock::acquire(home.path(), &account, Duration::from_millis(150), &clock)
                .expect("acquire attempt");
        assert!(blocked.is_none(), "a held lock must not be granted twice");

        drop(first);

        let second = AccountLock::acquire(home.path(), &account, Duration::from_secs(2), &clock)
            .expect("acquire")
            .expect("lock is free after release");
        assert_eq!(second.path(), AccountLock::path_in(home.path(), &account));
    }

    #[test]
    fn a_held_lock_reports_when_its_holder_took_it() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let account = AccountId::new("codex-work");
        let clock = SystemClock;

        let guard = AccountLock::acquire(home.path(), &account, Duration::ZERO, &clock)
            .expect("acquire")
            .expect("first holder");
        let recorded = AccountLock::held_since(home.path(), &account).expect("a held lock");

        assert!(recorded.as_second() > 0, "a real timestamp was recorded");
        drop(guard);
        assert_eq!(
            AccountLock::held_since(home.path(), &account),
            None,
            "a released lock is not held"
        );
    }

    #[test]
    fn a_lock_left_behind_by_a_dead_process_is_reclaimed_without_waiting() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let account = AccountId::new("codex-work");
        let clock = SystemClock;

        let mut child = std::process::Command::new("true")
            .spawn()
            .expect("spawn a short-lived process");
        let dead_pid = child.id();
        child.wait().expect("reap");

        let path = AccountLock::path_in(home.path(), &account);
        std::fs::write(
            &path,
            format!("{{\"pid\":{dead_pid},\"started_at\":\"2026-11-13T00:00:00Z\"}}"),
        )
        .expect("write a stale lock");

        let started = Instant::now();
        let guard = AccountLock::acquire(home.path(), &account, Duration::from_secs(8), &clock)
            .expect("acquire")
            .expect("stale lock is not a lock");

        assert!(started.elapsed() < Duration::from_secs(2), "no waiting");
        drop(guard);
    }

    #[test]
    fn a_state_lock_is_the_same_mechanism_over_its_own_path() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let path = home.path().join("state.lock");
        let clock = SystemClock;

        let held = FileLock::acquire(&path, Duration::ZERO, &clock)
            .expect("acquire")
            .expect("first holder");
        assert_eq!(held.path(), path);

        assert!(
            FileLock::acquire(&path, Duration::from_millis(100), &clock)
                .expect("acquire attempt")
                .is_none(),
            "the second holder must wait for the first"
        );

        drop(held);
        assert!(
            FileLock::acquire(&path, Duration::ZERO, &clock)
                .expect("acquire")
                .is_some(),
            "dropping releases the lock"
        );
        assert!(path.exists(), "a released lock file is left in place");
    }

    #[test]
    fn this_process_is_alive_and_a_vanished_one_is_not() {
        assert!(process_alive(std::process::id()));

        let mut child = std::process::Command::new("true")
            .spawn()
            .expect("spawn a short-lived process");
        let pid = child.id();
        child.wait().expect("reap");
        assert!(!process_alive(pid), "a reaped process is gone");
    }
}
