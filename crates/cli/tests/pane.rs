//! `quorgi pane` as a process with no terminal: it degrades to `get`'s text.
//!
//! Every test here runs the real binary with its stdout on a pipe, which is exactly
//! the condition the command has to survive: no escape codes, no raw mode, the human
//! text shape, and exit 0 even when an account failed (C22 keeps 1 for `refresh`).
//! The interactive half cannot be driven from a pipe; its rendering is covered by the
//! unit tests next to the renderer, through ratatui's test backend.

use std::fs;
use std::path::Path;

use jiff::Timestamp;

use quorgi_core::domain::{AccountId, ProviderId, Snapshot, Status, Window, WindowKind};

mod support;

use support::{run, temp_home};

const CONFIG_WITH_ONE_ACCOUNT: &str = r#"
[providers.codex]
ttl_secs = 300

[[accounts]]
id = "codex-main"
provider = "codex"
label = "Codex CLI"
credential = { kind = "none" }
"#;

fn write_config(home: &Path, body: &str) {
    fs::write(home.join("config.toml"), body).expect("write config");
}

fn window(name: &str, left: f64) -> Window {
    Window {
        id: name.to_lowercase(),
        name: name.to_string(),
        primary: name == "5-hour",
        kind: WindowKind::Recurring,
        duration_secs: Some(18_000),
        anchor: None,
        starts_at: None,
        // Not an exact minute: the pane and the `get` comparison run a moment apart,
        // and a countdown that lands on 1h0m in one run becomes 59m59s in the other.
        resets_at: Some(Timestamp::now() + jiff::SignedDuration::from_secs(4_537)),
        expires_at: None,
        used: None,
        limit: None,
        remaining: None,
        used_percent: Some(100.0 - left),
        remaining_percent: Some(left),
    }
}

fn snapshot(observed: Timestamp) -> Snapshot {
    Snapshot {
        account: AccountId::new("codex-main"),
        provider: ProviderId::new("codex"),
        status: Status::Ok,
        plan: Some("plus".to_string()),
        windows: vec![window("5-hour", 57.0), window("weekly", 95.0)],
        balances: Vec::new(),
        unlimited: false,
        reset_cards: None,
        observed_at: Some(observed),
        source_time: None,
        error: None,
    }
}

fn write_snapshot(home: &Path, snapshot: &Snapshot) {
    let dir = home.join("cache/snapshots");
    fs::create_dir_all(&dir).expect("snapshot directory");
    let text = serde_json::to_string(snapshot).expect("serialise the snapshot");
    fs::write(dir.join(format!("{}.json", snapshot.account)), text).expect("write the snapshot");
}

#[test]
fn a_piped_pane_prints_the_same_bytes_get_prints_and_exits_zero() {
    let home = temp_home();
    write_config(home.path(), CONFIG_WITH_ONE_ACCOUNT);
    write_snapshot(home.path(), &snapshot(Timestamp::now()));

    let pane = run(home.path(), &["pane"]);
    let get = run(home.path(), &["get", "--cached-only"]);

    assert_eq!(pane.code, 0, "stderr: {}", pane.stderr);
    assert_eq!(
        pane.stdout, get.stdout,
        "the pane degraded to another text shape"
    );
    assert!(pane.stdout.contains("Codex CLI"), "{}", pane.stdout);
    assert!(pane.stdout.contains("57%"), "{}", pane.stdout);
    assert!(
        !pane.stdout.contains('\u{1b}'),
        "escape codes reached a pipe"
    );
}

#[test]
fn the_default_get_reads_the_same_snapshots_the_pane_prints() {
    let home = temp_home();
    write_config(home.path(), CONFIG_WITH_ONE_ACCOUNT);
    write_snapshot(home.path(), &snapshot(Timestamp::now()));

    let pane = run(home.path(), &["pane"]);
    let get = run(home.path(), &["get"]);

    assert_eq!(pane.code, 0, "stderr: {}", pane.stderr);
    assert_eq!(get.code, 0, "stderr: {}", get.stderr);
    assert_eq!(pane.stdout, get.stdout);
}

#[test]
fn a_failed_account_is_a_marker_on_stdout_and_still_exit_zero() {
    let home = temp_home();
    write_config(
        home.path(),
        r#"
[providers.codex]
ttl_secs = 1

[[accounts]]
id = "codex-main"
provider = "codex"
label = "Codex CLI"
credential = { kind = "file", name = "/nonexistent/codex/auth.json" }
"#,
    );
    let old = Timestamp::from_second(Timestamp::now().as_second() - 600).expect("timestamp");
    write_snapshot(home.path(), &snapshot(old));

    let pane = run(home.path(), &["pane"]);

    assert_eq!(pane.code, 0, "a failed account is data, not an exit code");
    assert!(pane.stdout.contains("cfg!"), "{}", pane.stdout);
    assert!(
        pane.stdout.contains('~'),
        "the old observation keeps its age: {}",
        pane.stdout
    );
}

#[test]
fn an_unparseable_config_says_why_on_stdout_and_exits_two() {
    let home = temp_home();
    write_config(home.path(), "[[accounts]\n");

    let pane = run(home.path(), &["pane"]);

    assert_eq!(pane.code, 2);
    assert!(
        pane.stdout.contains("invalid config"),
        "the reason reaches the only stream a popup shows: {}",
        pane.stdout
    );
    assert!(
        pane.stdout.contains("hint: run quorgi doctor"),
        "{}",
        pane.stdout
    );
}

#[test]
fn no_config_at_all_names_the_setup_command_instead_of_printing_nothing() {
    let home = temp_home();

    let pane = run(home.path(), &["pane"]);

    assert_eq!(pane.code, 0, "stderr: {}", pane.stderr);
    assert_eq!(
        pane.stdout, "quorgi: no config · setup\n",
        "a pipe that prints nothing is a pane that drew nothing"
    );
}

#[test]
fn a_config_with_no_account_names_the_add_command_instead_of_printing_nothing() {
    let home = temp_home();
    write_config(home.path(), "[providers.codex]\nttl_secs = 300\n");

    let pane = run(home.path(), &["pane"]);

    assert_eq!(pane.code, 0, "stderr: {}", pane.stderr);
    assert_eq!(
        pane.stdout, "quorgi: no accounts · add\n",
        "a pipe that prints nothing is a pane that drew nothing"
    );
}

#[test]
fn a_disabled_account_is_no_account_at_all() {
    let home = temp_home();
    write_config(
        home.path(),
        r#"
[providers.codex]
ttl_secs = 300

[[accounts]]
id = "codex-main"
provider = "codex"
label = "Codex CLI"
enabled = false
credential = { kind = "none" }
"#,
    );

    let pane = run(home.path(), &["pane"]);

    assert_eq!(pane.code, 0, "stderr: {}", pane.stderr);
    assert_eq!(
        pane.stdout, "quorgi: no accounts · add\n",
        "{}",
        pane.stdout
    );
}

#[test]
fn pane_takes_no_arguments() {
    let home = temp_home();

    let pane = run(home.path(), &["pane", "codex-main"]);

    assert_eq!(pane.code, 2);
    assert!(
        pane.stderr.contains("pane takes no arguments"),
        "{}",
        pane.stderr
    );
}
