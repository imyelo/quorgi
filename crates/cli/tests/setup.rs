//! `quorgi setup` as a process: a dry run that writes nothing, and an apply that
//! backs up, replaces one entry, and asks Herdr to reload.
//!
//! Every case uses `--config` (or `HERDR_CONFIG_PATH`/`XDG_CONFIG_HOME`) so the real
//! `~/.config/herdr/config.toml` is never the target. The reload is never a real one:
//! `QUORGI_HERDR` points at a shell script that records its arguments and exits with
//! a chosen status, so a test can assert both the invocation and the failure path.

use std::fs;
use std::path::{Path, PathBuf};

use jiff::Timestamp;

use quorgi_core::domain::{AccountId, ProviderId, Snapshot, Status, Window, WindowKind};

mod support;

use support::{run_env, temp_home};

const HERDR_ENTRY: &str = "type = \"command\"";

fn write_quorgi_config(home: &Path) {
    fs::write(
        home.join("config.toml"),
        concat!(
            "[tabbar]\n",
            "trigger_refresh = false\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-main\"\n",
            "provider = \"codex\"\n",
            "label = \"Codex CLI\"\n",
            "\n",
            "[[accounts]]\n",
            "id = \"glm-work\"\n",
            "provider = \"codex\"\n",
            "label = \"GLM\"\n",
        ),
    )
    .expect("write config");
}

fn snapshot(account: &str, left: f64) -> Snapshot {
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
            resets_at: None,
            expires_at: None,
            used: None,
            limit: None,
            remaining: None,
            used_percent: Some(100.0 - left),
            remaining_percent: Some(left),
        }],
        balances: Vec::new(),
        reset_cards: None,
        observed_at: Some(Timestamp::now()),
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

/// A home with two accounts and fresh snapshots: the preview is known exactly.
fn two_accounts(home: &Path) {
    write_quorgi_config(home);
    write_snapshot(home, &snapshot("codex-main", 57.0));
    write_snapshot(home, &snapshot("glm-work", 95.0));
}

/// A Herdr stand-in that records the arguments it was given and exits as told.
fn fake_herdr(directory: &Path, status: i32, stderr: &str) -> (PathBuf, PathBuf) {
    let program = directory.join("fake-herdr");
    let log = directory.join("reload.log");

    let mut script = format!("#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\n", log.display());
    if !stderr.is_empty() {
        script.push_str(&format!("printf '%s\\n' '{stderr}' >&2\n"));
    }
    script.push_str(&format!("exit {status}\n"));

    fs::write(&program, script).expect("write fake herdr");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    (program, log)
}

fn reload_calls(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// The written file minus the one block `setup` inserted, for preservation checks.
fn strip_insertion(written: &str) -> String {
    let start = written.find("tab_bar_right = [").expect("an array key");
    let separator = "tab_bar_right_separator = \" · \"\n";
    let end = written.find(separator).expect("a separator line") + separator.len();
    let mut stripped = written.to_string();
    stripped.replace_range(start..end, "");
    stripped
}

fn herdr_target(home: &Path) -> PathBuf {
    home.join("herdr/config.toml")
}

fn directory_entries(directory: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(directory)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .to_string()
        })
        .collect();
    names.sort();
    names
}

/// The absolute path the dry run printed, so the entry can be checked against it.
fn pinned_binary(stdout: &str) -> String {
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("binary: "))
        .expect("a binary line")
        .to_string()
}

#[test]
fn a_dry_run_prints_the_plan_and_writes_nothing() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());

    let output = run_env(
        home.path(),
        &["setup", "--config", target.to_str().expect("utf8")],
        &[],
    );

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(output.stderr.is_empty(), "stderr: {}", output.stderr);
    assert!(
        output
            .stdout
            .starts_with(&format!("target: {}\n", target.display())),
        "{}",
        output.stdout
    );

    let binary = pinned_binary(&output.stdout);
    assert!(Path::new(&binary).is_absolute(), "{binary}");
    assert!(binary.ends_with("quorgi"), "{binary}");
    assert!(
        output
            .stdout
            .contains(&format!("command = \"{binary} tabbar\"")),
        "{}",
        output.stdout
    );
    assert!(output.stdout.contains("interval_seconds = 30"));
    assert!(output.stdout.contains("timeout_seconds = 2"));
    assert!(output.stdout.contains("tab_bar_right_separator = \" · \""));
    assert!(
        output
            .stdout
            .contains("accounts:\n  codex-main  Codex CLI  codex  snapshot\n  glm-work  GLM  codex  snapshot\n"),
        "the dry run must list the accounts the preview draws from: {}",
        output.stdout
    );
    assert!(
        output.stdout.contains("preview: CC 57% · GLM 95%"),
        "{}",
        output.stdout
    );
    assert!(
        output.stdout.contains("width: 16 columns"),
        "{}",
        output.stdout
    );
    assert!(!target.exists(), "a dry run must not create the file");
    assert!(!target.parent().expect("parent").exists());
}

#[test]
fn the_dry_run_says_which_accounts_have_a_snapshot() {
    let home = temp_home();
    write_quorgi_config(home.path());
    write_snapshot(home.path(), &snapshot("codex-main", 57.0));

    let output = run_env(
        home.path(),
        &[
            "setup",
            "--config",
            herdr_target(home.path()).to_str().expect("utf8"),
        ],
        &[],
    );

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        output.stdout.contains(
            "accounts:\n  codex-main  Codex CLI  codex  snapshot\n  glm-work  GLM  codex  no snapshot\n"
        ),
        "{}",
        output.stdout
    );
    assert!(
        output.stdout.contains("preview: CC 57%"),
        "only the stored account is on the preview: {}",
        output.stdout
    );
}

#[test]
fn apply_backs_up_writes_and_reloads() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    fs::create_dir_all(target.parent().expect("parent")).expect("herdr dir");

    let original = concat!(
        "onboarding = false\n",
        "\n",
        "[ui]\n",
        "copy_on_select = true\n",
        "\n",
        "[ui.toast]\n",
        "delivery = \"terminal\"\n",
        "\n",
        "[theme]\n",
        "name = \"tokyo-night\"\n",
        "auto_switch = false\n",
    );
    fs::write(&target, original).expect("seed");

    let (program, log) = fake_herdr(home.path(), 0, "");
    let output = run_env(
        home.path(),
        &[
            "setup",
            "--apply",
            "--config",
            target.to_str().expect("utf8"),
        ],
        &[("QUORGI_HERDR", program.to_str().expect("utf8"))],
    );

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(output.stderr.is_empty(), "stderr: {}", output.stderr);
    assert!(output.stdout.contains("wrote: "), "{}", output.stdout);
    assert!(output.stdout.contains("backup: "), "{}", output.stdout);

    let written = fs::read_to_string(&target).expect("read");
    let binary = pinned_binary(&output.stdout);
    assert!(
        written.contains(&format!("command = \"{binary} tabbar\"")),
        "{written}"
    );
    assert_eq!(written.matches(HERDR_ENTRY).count(), 1, "{written}");
    assert!(written.contains("tab_bar_right_separator = \" · \""));
    // Everything the user had is still there, byte for byte: remove exactly the
    // inserted block and the original file reappears.
    assert_eq!(strip_insertion(&written), original, "{written}");

    let backup = home.path().join("herdr/config.toml.bak");
    assert_eq!(fs::read_to_string(&backup).expect("backup"), original);
    assert_eq!(
        directory_entries(target.parent().expect("parent")),
        ["config.toml", "config.toml.bak"],
        "no temporary file may survive the write"
    );
    assert_eq!(reload_calls(&log), ["server", "reload-config"]);
}

#[test]
fn a_second_apply_changes_nothing_and_does_not_reload_again() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    fs::create_dir_all(target.parent().expect("parent")).expect("herdr dir");
    fs::write(&target, "[ui]\ncopy_on_select = true\n").expect("seed");

    let (program, log) = fake_herdr(home.path(), 0, "");
    let environment = [("QUORGI_HERDR", program.to_str().expect("utf8"))];
    let arguments = [
        "setup",
        "--apply",
        "--config",
        target.to_str().expect("utf8"),
    ];

    let first = run_env(home.path(), &arguments, &environment);
    assert_eq!(first.code, 0, "stderr: {}", first.stderr);
    let after_first = fs::read_to_string(&target).expect("read");

    let second = run_env(home.path(), &arguments, &environment);
    assert_eq!(second.code, 0, "stderr: {}", second.stderr);
    assert!(second.stdout.contains("unchanged: "), "{}", second.stdout);
    assert_eq!(fs::read_to_string(&target).expect("read"), after_first);
    assert_eq!(
        reload_calls(&log),
        ["server", "reload-config"],
        "an unchanged file must not trigger a reload"
    );
    assert_eq!(
        directory_entries(target.parent().expect("parent")),
        ["config.toml", "config.toml.bak"],
        "the second run must not add a stamped backup"
    );
}

#[test]
fn a_hand_written_entry_is_replaced_in_place() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    fs::create_dir_all(target.parent().expect("parent")).expect("herdr dir");
    fs::write(
        &target,
        concat!(
            "[ui]\n",
            "tab_bar_right = [\n",
            "  { type = \"zoom\" },\n",
            "  { type = \"command\", command = \"quorgi tabbar\", interval_seconds = 30, timeout_seconds = 2 },\n",
            "]\n",
            "tab_bar_right_separator = \" | \"\n",
        ),
    )
    .expect("seed");

    let (program, _log) = fake_herdr(home.path(), 0, "");
    let output = run_env(
        home.path(),
        &[
            "setup",
            "--apply",
            "--config",
            target.to_str().expect("utf8"),
        ],
        &[("QUORGI_HERDR", program.to_str().expect("utf8"))],
    );

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let written = fs::read_to_string(&target).expect("read");
    let binary = pinned_binary(&output.stdout);

    assert_eq!(written.matches(HERDR_ENTRY).count(), 1, "{written}");
    assert!(written.contains(&format!("command = \"{binary} tabbar\"")));
    assert!(
        !written.contains("command = \"quorgi tabbar\""),
        "{written}"
    );
    assert!(written.contains("{ type = \"zoom\" }"), "{written}");
    assert!(
        written.contains("tab_bar_right_separator = \" | \"\n"),
        "an existing separator is the user's choice: {written}"
    );
}

#[test]
fn a_malformed_target_is_reported_and_left_alone() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    fs::create_dir_all(target.parent().expect("parent")).expect("herdr dir");
    fs::write(&target, "[ui\ncopy_on_select = true\n").expect("seed");

    let (program, log) = fake_herdr(home.path(), 0, "");
    let output = run_env(
        home.path(),
        &[
            "setup",
            "--apply",
            "--config",
            target.to_str().expect("utf8"),
        ],
        &[("QUORGI_HERDR", program.to_str().expect("utf8"))],
    );

    assert_eq!(output.code, 2, "stderr: {}", output.stderr);
    assert!(
        output.stderr.contains("cannot update Herdr config"),
        "{}",
        output.stderr
    );
    assert!(output.stderr.contains("line: 1"), "{}", output.stderr);
    assert_eq!(
        fs::read_to_string(&target).expect("read"),
        "[ui\ncopy_on_select = true\n"
    );
    assert!(!target.with_extension("toml.bak").exists());
    assert_eq!(
        directory_entries(target.parent().expect("parent")),
        ["config.toml"]
    );
    assert!(reload_calls(&log).is_empty(), "no reload after a failure");
}

#[test]
fn a_failing_reload_reports_stderr_but_keeps_the_written_file() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    fs::create_dir_all(target.parent().expect("parent")).expect("herdr dir");
    fs::write(&target, "[ui]\ncopy_on_select = true\n").expect("seed");

    let (program, log) = fake_herdr(home.path(), 7, "no server is running");
    let output = run_env(
        home.path(),
        &[
            "setup",
            "--apply",
            "--config",
            target.to_str().expect("utf8"),
        ],
        &[("QUORGI_HERDR", program.to_str().expect("utf8"))],
    );

    assert_eq!(
        output.code, 2,
        "a failed reload is a hard error (C22), not an account failure: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("no server is running"),
        "Herdr's stderr must be reported: {}",
        output.stderr
    );
    assert!(target.exists(), "the write is not rolled back");
    let written = fs::read_to_string(&target).expect("read");
    assert_eq!(written.matches(HERDR_ENTRY).count(), 1, "{written}");
    assert!(home.path().join("herdr/config.toml.bak").exists());
    assert_eq!(reload_calls(&log), ["server", "reload-config"]);
}

#[test]
fn the_target_is_config_then_herdr_config_path_then_xdg() {
    let home = temp_home();
    two_accounts(home.path());

    let explicit = home.path().join("explicit.toml");
    let herdr_override = home.path().join("herdr-path.toml");
    let xdg = home.path().join("xdg");

    let output = run_env(
        home.path(),
        &["setup", "--config", explicit.to_str().expect("utf8")],
        &[("HERDR_CONFIG_PATH", herdr_override.to_str().expect("utf8"))],
    );
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        output
            .stdout
            .starts_with(&format!("target: {}\n", explicit.display())),
        "{}",
        output.stdout
    );

    let output = run_env(
        home.path(),
        &["setup"],
        &[("HERDR_CONFIG_PATH", herdr_override.to_str().expect("utf8"))],
    );
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        output
            .stdout
            .starts_with(&format!("target: {}\n", herdr_override.display())),
        "{}",
        output.stdout
    );

    let output = run_env(
        home.path(),
        &["setup"],
        &[("XDG_CONFIG_HOME", xdg.to_str().expect("utf8"))],
    );
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        output.stdout.starts_with(&format!(
            "target: {}\n",
            xdg.join("herdr/config.toml").display()
        )),
        "{}",
        output.stdout
    );
    assert!(!xdg.exists(), "a dry run must not create the directory");
}

#[test]
fn apply_creates_a_missing_target_and_its_directory() {
    let home = temp_home();
    two_accounts(home.path());
    let target = home.path().join("fresh/herdr/config.toml");

    let (program, _log) = fake_herdr(home.path(), 0, "");
    let output = run_env(
        home.path(),
        &[
            "setup",
            "--apply",
            "--config",
            target.to_str().expect("utf8"),
        ],
        &[("QUORGI_HERDR", program.to_str().expect("utf8"))],
    );

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    let written = fs::read_to_string(&target).expect("read");
    assert_eq!(written.matches(HERDR_ENTRY).count(), 1, "{written}");
    assert!(!output.stdout.contains("backup: "), "{}", output.stdout);
    assert_eq!(
        directory_entries(target.parent().expect("parent")),
        ["config.toml"],
        "no temporary file may survive the write"
    );
}

#[test]
fn unknown_options_are_usage_errors() {
    let home = temp_home();

    let output = run_env(home.path(), &["setup", "--apply-now"], &[]);

    assert_eq!(output.code, 2);
    assert!(
        output.stderr.contains("unknown option"),
        "{}",
        output.stderr
    );
}
