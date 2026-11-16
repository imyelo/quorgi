//! One way to replace a file without ever exposing a partial document.
//!
//! Every file quorgi owns is written to a temporary sibling and renamed into place.
//! A reader therefore either sees the previous document or the next one, and a
//! crashed writer leaves at most a temporary file that no reader looks at.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `dir/file_name` by way of a temporary file in `dir`.
pub(crate) fn write(dir: &Path, file_name: &str, bytes: &[u8]) -> io::Result<()> {
    write_with_mode(dir, file_name, bytes, None)
}

/// The same write, with the file readable by its owner only on Unix.
pub(crate) fn write_private(dir: &Path, file_name: &str, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    {
        write_with_mode(dir, file_name, bytes, Some(0o600))
    }
    #[cfg(not(unix))]
    {
        write_with_mode(dir, file_name, bytes, None)
    }
}

fn write_with_mode(dir: &Path, file_name: &str, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    fs::create_dir_all(dir)?;

    let target = dir.join(file_name);
    let temp = dir.join(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));

    // Close the file before renaming: the rename must not race the flush.
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(mode);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }

    if let Err(error) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }

    Ok(())
}
