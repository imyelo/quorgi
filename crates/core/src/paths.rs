//! Where quorgi keeps its files.
//!
//! `QUORGI_HOME` replaces all three roots at once. Without it the roots follow
//! XDG, which keeps the layout familiar to anyone who has read the data layout
//! table: config, cache and state each under their own XDG root.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    config_dir: PathBuf,
    cache_dir: PathBuf,
    state_dir: PathBuf,
}

impl Paths {
    /// Resolves the roots from the process environment.
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var_os(name))
    }

    /// Resolves the roots from any source of environment values.
    ///
    /// Taking a lookup instead of reading the environment directly is what makes
    /// relocation testable without touching a real home directory.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Self {
        let value = |name: &str| lookup(name).filter(|found| !found.is_empty());

        if let Some(home) = value("QUORGI_HOME") {
            let home = PathBuf::from(home);
            return Self {
                cache_dir: home.join("cache"),
                state_dir: home.join("state"),
                config_dir: home,
            };
        }

        let home = value("HOME").map(PathBuf::from).unwrap_or_default();
        let root = |variable: &str, fallback: &str| {
            value(variable)
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(fallback))
                .join("quorgi")
        };

        Self {
            config_dir: root("XDG_CONFIG_HOME", ".config"),
            cache_dir: root("XDG_CACHE_HOME", ".cache"),
            state_dir: root("XDG_STATE_HOME", ".local/state"),
        }
    }

    /// The directory holding `config.toml` and the secret store.
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    /// The project's own secret store. It is created on first write, with mode 0600.
    pub fn secrets_file(&self) -> PathBuf {
        self.config_dir.join("secrets.toml")
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// One file per account, named after the account id.
    pub fn snapshots_dir(&self) -> PathBuf {
        self.cache_dir.join("snapshots")
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// The cross-process coordination state: attempt times and backoff levels.
    pub fn state_file(&self) -> PathBuf {
        self.state_dir.join("state.json")
    }

    /// One lock file per account.
    pub fn locks_dir(&self) -> PathBuf {
        self.state_dir.join("locks")
    }

    /// Creates the three roots. It never creates the secret store: a file that
    /// does not exist yet must not appear just because something was read.
    pub fn ensure_layout(&self) -> io::Result<()> {
        create_dir(&self.config_dir)?;
        create_dir(&self.cache_dir)?;
        create_dir(&self.state_dir)
    }
}

/// Creates a directory readable only by its owner, recursively.
fn create_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;

        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    }

    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::path::Path;

    use super::Paths;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), OsString::from(value)))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn quorgi_home_replaces_every_root() {
        let paths = Paths::from_lookup(lookup(&[
            ("QUORGI_HOME", "/tmp/quorgi-home"),
            ("XDG_CONFIG_HOME", "/xdg/config"),
            ("XDG_CACHE_HOME", "/xdg/cache"),
            ("XDG_STATE_HOME", "/xdg/state"),
        ]));

        assert_eq!(paths.config_dir(), Path::new("/tmp/quorgi-home"));
        assert_eq!(
            paths.config_file(),
            Path::new("/tmp/quorgi-home/config.toml")
        );
        assert_eq!(
            paths.secrets_file(),
            Path::new("/tmp/quorgi-home/secrets.toml")
        );
        assert_eq!(paths.cache_dir(), Path::new("/tmp/quorgi-home/cache"));
        assert_eq!(
            paths.snapshots_dir(),
            Path::new("/tmp/quorgi-home/cache/snapshots")
        );
        assert_eq!(paths.state_dir(), Path::new("/tmp/quorgi-home/state"));
        assert_eq!(paths.locks_dir(), Path::new("/tmp/quorgi-home/state/locks"));
    }

    #[test]
    fn without_quorgi_home_the_roots_follow_xdg() {
        let paths = Paths::from_lookup(lookup(&[
            ("HOME", "/home/someone"),
            ("XDG_CONFIG_HOME", "/xdg/config"),
            ("XDG_CACHE_HOME", "/xdg/cache"),
            ("XDG_STATE_HOME", "/xdg/state"),
        ]));

        assert_eq!(paths.config_dir(), Path::new("/xdg/config/quorgi"));
        assert_eq!(paths.cache_dir(), Path::new("/xdg/cache/quorgi"));
        assert_eq!(paths.state_dir(), Path::new("/xdg/state/quorgi"));
    }

    #[test]
    fn xdg_defaults_live_under_home() {
        let paths = Paths::from_lookup(lookup(&[("HOME", "/home/someone")]));

        assert_eq!(
            paths.config_dir(),
            Path::new("/home/someone/.config/quorgi")
        );
        assert_eq!(paths.cache_dir(), Path::new("/home/someone/.cache/quorgi"));
        assert_eq!(
            paths.state_dir(),
            Path::new("/home/someone/.local/state/quorgi")
        );
    }

    #[test]
    fn an_empty_quorgi_home_is_ignored() {
        let paths = Paths::from_lookup(lookup(&[("QUORGI_HOME", ""), ("HOME", "/home/someone")]));

        assert_eq!(
            paths.config_dir(),
            Path::new("/home/someone/.config/quorgi")
        );
    }

    #[test]
    fn the_layout_creates_roots_but_not_the_secret_store() {
        let home = tempfile::TempDir::new().expect("temp dir");
        let paths = Paths::from_lookup(lookup(&[(
            "QUORGI_HOME",
            home.path().to_str().expect("utf8 path"),
        )]));

        paths.ensure_layout().expect("layout");

        assert!(paths.config_dir().is_dir());
        assert!(paths.cache_dir().is_dir());
        assert!(paths.state_dir().is_dir());
        assert!(!paths.secrets_file().exists());
    }
}
