//! `quorgi open` as a process: the height it asks Herdr for, measured from the stored
//! accounts, or the manifest's fallback when there is nothing to measure.
//!
//! Herdr itself is never invoked: `QUORGI_HERDR` points at a shell script that records
//! the arguments and exits 0, so a test can read the `--height` the command passed.

#![cfg(unix)]

mod support;

use std::fs;
use std::path::Path;

use jiff::Timestamp;

use quorgi_core::domain::{AccountId, ProviderId, Snapshot, Status, Window, WindowKind};

use support::{run_with, temp_home};

fn snapshot(account: &str) -> Snapshot {
    Snapshot {
        account: AccountId::new(account),
        provider: ProviderId::new("codex"),
        status: Status::Ok,
        plan: None,
        windows: vec![Window {
            id: "5h".to_string(),
            name: "5-hour".to_string(),
            primary: true,
            kind: WindowKind::Recurring,
            duration_secs: Some(18_000),
            anchor: None,
            starts_at: None,
            resets_at: Some(Timestamp::now() + jiff::SignedDuration::from_secs(3_600)),
            expires_at: None,
            used: None,
            limit: None,
            remaining: None,
            used_percent: Some(43.0),
            remaining_percent: Some(57.0),
        }],
        balances: Vec::new(),
        unlimited: false,
        reset_cards: None,
        observed_at: Some(Timestamp::now()),
        source_time: None,
        error: None,
    }
}

fn write_snapshot(home: &Path, account: &str) {
    let dir = home.join("cache/snapshots");
    fs::create_dir_all(&dir).expect("snapshot directory");
    let text = serde_json::to_string(&snapshot(account)).expect("serialise the snapshot");
    fs::write(dir.join(format!("{account}.json")), text).expect("write the snapshot");
}

/// A config with `accounts` enabled accounts, and a fresh snapshot for each.
fn configured(home: &Path, accounts: usize) {
    let mut text = String::new();
    for at in 0..accounts {
        text.push_str(&format!(
            "[[accounts]]\nid = \"account-{at}\"\nprovider = \"codex\"\nlabel = \"Account {at}\"\n\n"
        ));
        write_snapshot(home, &format!("account-{at}"));
    }
    fs::write(home.join("config.toml"), text).expect("write config");
}

/// A fake `herdr` that records the full invocation on one line and exits 0.
fn fake_herdr(home: &Path) -> std::path::PathBuf {
    let program = home.join("fake-herdr");
    let log = home.join("herdr.log");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 0\n",
        log.display()
    );
    fs::write(&program, script).expect("write fake herdr");
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    program
}

fn herdr_log(home: &Path) -> String {
    fs::read_to_string(home.join("herdr.log")).expect("the fake herdr was never called")
}

/// The number after `--height`, in cells.
fn height_of(log: &str) -> usize {
    let at = log.find("--height ").expect("a height flag");
    log[at + "--height ".len()..]
        .split_whitespace()
        .next()
        .expect("a height value")
        .parse()
        .expect("a number of cells")
}

#[test]
fn an_explicit_pane_height_is_passed_as_written() {
    let home = temp_home();
    configured(home.path(), 2);
    let mut config = fs::read_to_string(home.path().join("config.toml")).expect("config");
    config.insert_str(0, "[pane]\nheight = 40\n\n");
    fs::write(home.path().join("config.toml"), config).expect("write config");

    let program = fake_herdr(home.path());
    let output = run_with(
        home.path(),
        &["open"],
        &[("QUORGI_HERDR", program.as_path())],
    );

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        herdr_log(home.path()).contains("--height 40"),
        "{}",
        herdr_log(home.path())
    );
}

#[test]
fn more_accounts_ask_for_a_taller_popup() {
    let one = temp_home();
    configured(one.path(), 1);
    let one_program = fake_herdr(one.path());
    let one_output = run_with(
        one.path(),
        &["open"],
        &[("QUORGI_HERDR", one_program.as_path())],
    );

    let six = temp_home();
    configured(six.path(), 6);
    let six_program = fake_herdr(six.path());
    let six_output = run_with(
        six.path(),
        &["open"],
        &[("QUORGI_HERDR", six_program.as_path())],
    );

    assert_eq!(one_output.code, 0, "stderr: {}", one_output.stderr);
    assert_eq!(six_output.code, 0, "stderr: {}", six_output.stderr);

    let one_height = height_of(&herdr_log(one.path()));
    let six_height = height_of(&herdr_log(six.path()));
    assert!(
        six_height > one_height,
        "six accounts need more rows than one: {six_height} vs {one_height}"
    );
}

#[test]
fn a_config_that_does_not_parse_keeps_the_manifest_height() {
    let home = temp_home();
    fs::write(home.path().join("config.toml"), "this is not toml\n").expect("write config");

    let program = fake_herdr(home.path());
    let output = run_with(
        home.path(),
        &["open"],
        &[("QUORGI_HERDR", program.as_path())],
    );

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(height_of(&herdr_log(home.path())), 29);
}
