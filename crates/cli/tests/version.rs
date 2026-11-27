//! `quorgi --version`: the first thing a `cargo install` user types.
//!
//! The assertion is the contract with a package registry, not with a feature: the
//! number printed is the version in the crate manifest, so a bug report names the
//! build it came from. Nothing here opens the configuration.

mod support;

use support::{run, temp_home};

#[test]
fn version_prints_the_package_version() {
    let home = temp_home();

    for flag in ["--version", "-V", "version"] {
        let output = run(home.path(), &[flag]);
        assert_eq!(output.code, 0, "{flag} exits 0: {}", output.stderr);
        assert_eq!(
            output.stdout.trim(),
            format!("quorgi {}", env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(output.stderr, "", "{flag} keeps stderr quiet");
    }
}
