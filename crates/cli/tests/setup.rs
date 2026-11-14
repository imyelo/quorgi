//! `quorgi setup` as a process: a dry run that writes nothing, and an apply that
//! backs up, replaces one entry, appends one keybinding, writes the plugin manifest
//! and asks Herdr to link it.
//!
//! Every case uses `--config`/`--plugin-dir` (or `HERDR_CONFIG_PATH`/`XDG_CONFIG_HOME`)
//! so the real `~/.config/herdr/config.toml` and the real plugin registry are never
//! the target. Herdr itself is never invoked: `QUORGI_HERDR` points at a shell script
//! that answers `plugin list` from a state file, records every call, and exits with a
//! chosen status, so a test can assert both the invocation and the failure paths.

use std::fs;
use std::path::{Path, PathBuf};

use jiff::Timestamp;

use quorgi_core::domain::{AccountId, ProviderId, Snapshot, Status, Window, WindowKind};
use quorgi_core::plugin;

mod support;

use support::{run_env, temp_home};

const HERDR_ENTRY: &str = "type = \"command\"";
const KEYBINDING: &str = "[[keys.command]]";
const MANIFEST_PATH: &str = "herdr-plugin/herdr-plugin.toml";

/// What the fake `herdr` answers, so a test decides each subcommand separately.
struct FakeHerdr {
    list: String,
    link_status: i32,
    link_body: String,
    reload_status: i32,
    reload_stderr: String,
}

impl Default for FakeHerdr {
    fn default() -> Self {
        Self {
            list: "{\"result\":{\"plugins\":[]}}\n".to_string(),
            link_status: 0,
            link_body: "{\"result\":{\"plugin\":{\"plugin_id\":\"quorgi\"}}}\n".to_string(),
            reload_status: 0,
            reload_stderr: String::new(),
        }
    }
}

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
        unlimited: false,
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

/// A Herdr stand-in that answers `plugin list` from a state file, records every call
/// on one line, and learns about a link so a second apply can skip it.
fn fake_herdr_with(directory: &Path, fake: &FakeHerdr) -> (PathBuf, PathBuf) {
    let program = directory.join("fake-herdr");
    let log = directory.join("herdr.log");
    let state = directory.join("plugins.json");

    let stderr = if fake.reload_stderr.is_empty() {
        String::new()
    } else {
        format!("printf '%s\\n' '{}' >&2\n", fake.reload_stderr)
    };
    let script = format!(
        "#!/bin/sh\n\
         printf '%s\\n' \"$*\" >> '{log}'\n\
         case \"$*\" in\n\
         'plugin list --json')\n\
           if [ -f '{state}' ]; then cat '{state}'; else printf '%s\\n' '{empty}'; fi\n\
           exit 0;;\n\
         'plugin link '*)\n\
           printf '{{\"result\":{{\"plugins\":[{{\"plugin_id\":\"quorgi\",\"manifest_path\":\"%s/herdr-plugin.toml\",\"plugin_root\":\"%s\",\"enabled\":true}}]}}}}\\n' \"$3\" \"$3\" > '{state}'\n\
           printf '%s\\n' '{link_body}'\n\
           exit {link_status};;\n\
         'server reload-config')\n\
           {stderr}  exit {reload_status};;\n\
         esac\n\
         exit 0\n",
        log = log.display(),
        state = state.display(),
        empty = fake.list.trim_end(),
        link_body = fake.link_body.trim_end(),
        link_status = fake.link_status,
        reload_status = fake.reload_status,
    );
    fs::write(&program, script).expect("write fake herdr");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("chmod");
    }

    (program, log)
}

/// The fake that only cares about reload, for tests that predate the plugin.
fn fake_herdr(directory: &Path, status: i32, stderr: &str) -> (PathBuf, PathBuf) {
    fake_herdr_with(
        directory,
        &FakeHerdr {
            reload_status: status,
            reload_stderr: stderr.to_string(),
            ..FakeHerdr::default()
        },
    )
}

/// Every call the fake recorded, one invocation per line.
fn herdr_calls(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// The reloads among the recorded calls.
fn reloads(log: &Path) -> Vec<String> {
    herdr_calls(log)
        .into_iter()
        .filter(|call| call == "server reload-config")
        .collect()
}

/// The links among the recorded calls.
fn links(log: &Path) -> Vec<String> {
    herdr_calls(log)
        .into_iter()
        .filter(|call| call.starts_with("plugin link"))
        .collect()
}

/// The JSON `plugin list --json` prints once this manifest is linked.
fn listed(manifest: &Path) -> String {
    format!(
        "{{\"result\":{{\"plugins\":[{{\"plugin_id\":\"quorgi\",\"name\":\"quorgi\",\"version\":\"{}\",\"min_herdr_version\":\"0.9.5\",\"manifest_path\":\"{}\",\"plugin_root\":\"{}\",\"enabled\":true}}]}}}}",
        plugin::VERSION,
        manifest.display(),
        manifest.parent().expect("a parent").display()
    )
}

/// The written file minus the two blocks `setup` inserted, for preservation checks.
fn strip_insertion(written: &str) -> String {
    let start = written.find("tab_bar_right = [").expect("an array key");
    let separator = "tab_bar_right_separator = \" · \"\n";
    let end = written.find(separator).expect("a separator line") + separator.len();
    let mut stripped = written.to_string();
    stripped.replace_range(start..end, "");

    if let Some(at) = stripped.find("# quorgi-managed keybinding") {
        stripped.truncate(at);
        while stripped.ends_with("\n\n") {
            stripped.pop();
        }
    }

    stripped
}

fn herdr_target(home: &Path) -> PathBuf {
    home.join("herdr/config.toml")
}

/// Where `setup` writes the manifest when `--plugin-dir` is not passed.
fn plugin_dir(home: &Path) -> PathBuf {
    home.join("herdr-plugin")
}

fn manifest_path(home: &Path) -> PathBuf {
    home.join(MANIFEST_PATH)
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
    assert_eq!(
        reloads(&log),
        ["server reload-config"],
        "the config was written, so the keybinding is reloaded"
    );
    assert_eq!(links(&log).len(), 1, "the plugin was linked once");
    assert_eq!(
        output.stdout.matches("linked: ").count(),
        1,
        "{}",
        output.stdout
    );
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
    let manifest_after_first = fs::read_to_string(manifest_path(home.path())).expect("manifest");

    let second = run_env(home.path(), &arguments, &environment);
    assert_eq!(second.code, 0, "stderr: {}", second.stderr);
    assert!(second.stdout.contains("unchanged: "), "{}", second.stdout);
    assert!(
        second.stdout.contains("already linked: "),
        "{}",
        second.stdout
    );
    assert_eq!(fs::read_to_string(&target).expect("read"), after_first);
    assert_eq!(
        after_first.matches(KEYBINDING).count(),
        1,
        "one keybinding, not two: {after_first}"
    );
    assert_eq!(
        reloads(&log),
        ["server reload-config"],
        "an unchanged file must not trigger a reload"
    );
    assert_eq!(
        links(&log).len(),
        1,
        "the second run must not link a plugin Herdr already lists"
    );
    assert_eq!(
        directory_entries(target.parent().expect("parent")),
        ["config.toml", "config.toml.bak"],
        "the second run must not add a stamped backup"
    );
    assert_eq!(
        fs::read_to_string(manifest_path(home.path())).expect("manifest"),
        manifest_after_first,
        "the manifest is byte-stable"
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
    assert!(
        herdr_calls(&log).is_empty(),
        "no Herdr call after a planning failure"
    );
    assert!(
        !plugin_dir(home.path()).exists(),
        "no manifest after a failure"
    );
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
    assert_eq!(reloads(&log), ["server reload-config"]);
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

    // The test harness sets HERDR_CONFIG_PATH for isolation; empty means absent,
    // so this case can still prove that XDG is the fallback.
    let output = run_env(
        home.path(),
        &["setup"],
        &[
            ("HERDR_CONFIG_PATH", ""),
            ("XDG_CONFIG_HOME", xdg.to_str().expect("utf8")),
        ],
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
fn the_dry_run_prints_the_manifest_the_binding_the_link_and_the_open_hint() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    let manifest = manifest_path(home.path());

    let (program, log) = fake_herdr(home.path(), 0, "");
    let output = run_env(
        home.path(),
        &["setup"],
        &[
            ("HERDR_CONFIG_PATH", target.to_str().expect("utf8")),
            ("QUORGI_HERDR", program.to_str().expect("utf8")),
        ],
    );

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);

    // The keybinding: the entry Herdr reads from config.toml.
    assert!(output.stdout.contains("keybinding:\n"), "{}", output.stdout);
    let key_line = format!("key = \"{}\"", plugin::KEY);
    for line in [
        "[[keys.command]]",
        key_line.as_str(),
        "type = \"plugin_action\"",
        "command = \"quorgi.open\"",
        "description = \"Open quorgi usage\"",
    ] {
        assert!(
            output.stdout.contains(line),
            "{line} missing: {}",
            output.stdout
        );
    }

    // The manifest: path and full body.
    let binary = pinned_binary(&output.stdout);
    assert!(
        output
            .stdout
            .contains(&format!("manifest: {}\n", manifest.display())),
        "{}",
        output.stdout
    );
    assert!(
        output.stdout.contains("pane: 80% x 70%"),
        "{}",
        output.stdout
    );
    for line in [
        "id = \"quorgi\"",
        "name = \"quorgi\"",
        &format!("version = \"{}\"", plugin::VERSION),
        "min_herdr_version = \"0.9.5\"",
        "placement = \"popup\"",
        "width = \"80%\"",
        "height = \"70%\"",
        &format!("command = [\"{binary}\", \"pane\"]"),
        "contexts = [\"global\"]",
        "command = [\"herdr\", \"plugin\", \"pane\", \"open\", \"--plugin\", \"quorgi\", \"--entrypoint\", \"pane\", \"--placement\", \"popup\"]",
    ] {
        assert!(
            output.stdout.contains(line),
            "{line} missing from: {}",
            output.stdout
        );
    }

    // The link command and the one line that says how to open the pane.
    assert!(
        output.stdout.contains(&format!(
            "link: {} plugin link {} --enabled",
            program.display(),
            plugin_dir(home.path()).display()
        )),
        "{}",
        output.stdout
    );
    assert!(
        output.stdout.contains(&format!(
            "open: press {} in Herdr, or run `herdr plugin pane open --plugin quorgi --entrypoint pane --placement popup`",
            plugin::KEY
        )),
        "{}",
        output.stdout
    );

    assert!(
        !plugin_dir(home.path()).exists(),
        "a dry run writes no manifest"
    );
    assert!(!target.exists(), "a dry run writes no config");
    assert!(herdr_calls(&log).is_empty(), "a dry run calls no Herdr");
}

#[test]
fn apply_installs_the_manifest_beside_the_tab_bar() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    fs::create_dir_all(target.parent().expect("parent")).expect("herdr dir");
    fs::write(&target, "[ui]\ncopy_on_select = true\n").expect("seed");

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
    assert!(
        output.stdout.contains("wrote manifest: "),
        "{}",
        output.stdout
    );
    assert!(
        output
            .stdout
            .contains("note: restart the Herdr server to load the manifest"),
        "Herdr does not hot-reload a manifest, and the output must say so: {}",
        output.stdout
    );

    let manifest = fs::read_to_string(manifest_path(home.path())).expect("manifest");
    let binary = pinned_binary(&output.stdout);
    assert!(Path::new(&binary).is_absolute(), "{binary}");
    assert!(
        manifest.contains(&format!("command = [\"{binary}\", \"pane\"]\n")),
        "the pane command must use the absolute binary path: {manifest}"
    );
    assert!(
        manifest.contains("min_herdr_version = \"0.9.5\""),
        "{manifest}"
    );
    assert!(manifest.contains("placement = \"popup\""), "{manifest}");

    let written = fs::read_to_string(&target).expect("config");
    assert!(written.contains("[[keys.command]]"), "{written}");
    assert!(
        written.contains(&format!("key = \"{}\"", plugin::KEY)),
        "{written}"
    );
    assert_eq!(written.matches("command = \"quorgi.open\"").count(), 1);

    assert_eq!(
        links(&log),
        [format!(
            "plugin link {} --enabled",
            plugin_dir(home.path()).display()
        )]
    );
    assert_eq!(reloads(&log), ["server reload-config"]);
}

#[test]
fn a_pane_section_overrides_the_popup_size() {
    let home = temp_home();
    let target = herdr_target(home.path());
    fs::write(
        home.path().join("config.toml"),
        concat!(
            "[pane]\n",
            "width = 100\n",
            "height = \"50%\"\n",
            "\n",
            "[tabbar]\n",
            "trigger_refresh = false\n",
        ),
    )
    .expect("write config");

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
    let manifest = fs::read_to_string(manifest_path(home.path())).expect("manifest");
    assert!(manifest.contains("width = 100\n"), "{manifest}");
    assert!(manifest.contains("height = \"50%\"\n"), "{manifest}");
    assert!(!manifest.contains("width = \"80%\""), "{manifest}");
}

#[test]
fn a_pane_key_overrides_the_default_binding() {
    let home = temp_home();
    let target = herdr_target(home.path());
    fs::write(
        home.path().join("config.toml"),
        concat!(
            "[pane]\n",
            "key = \"alt+o\"\n",
            "\n",
            "[tabbar]\n",
            "trigger_refresh = false\n",
        ),
    )
    .expect("write config");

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
    assert!(
        output.stdout.contains("open: press alt+o in Herdr"),
        "{}",
        output.stdout
    );
    let written = fs::read_to_string(&target).expect("config");
    assert!(written.contains("key = \"alt+o\"\n"), "{written}");
    assert!(
        !written.contains(&format!("key = \"{}\"", plugin::KEY)),
        "the default must not be written as well: {written}"
    );
}

#[test]
fn apply_rewrites_the_managed_binding_in_place_instead_of_appending() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    fs::create_dir_all(target.parent().expect("parent")).expect("herdr dir");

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
    let installed = fs::read_to_string(&target).expect("config");

    // The file as the previous release left it: one managed binding on the built-in
    // `goto` key, everything else already installed.
    let current = format!("key = \"{}\"", plugin::KEY);
    let legacy = installed.replace(&current, "key = \"prefix+g\"");
    assert_ne!(legacy, installed, "the seed must differ in the key");
    fs::write(&target, &legacy).expect("seed the old binding");

    let second = run_env(home.path(), &arguments, &environment);
    assert_eq!(second.code, 0, "stderr: {}", second.stderr);

    let recovered = fs::read_to_string(&target).expect("config");
    assert_eq!(
        recovered, installed,
        "the rewrite must touch no byte besides the key value"
    );
    assert_eq!(
        recovered.matches("command = \"quorgi.open\"").count(),
        1,
        "{recovered}"
    );
    assert_eq!(
        recovered.matches(KEYBINDING).count(),
        1,
        "a migration rewrites, it never appends: {recovered}"
    );
    assert_eq!(
        reloads(&log),
        ["server reload-config", "server reload-config"],
        "a rekeyed binding must be reloaded"
    );
}

#[test]
fn a_plugin_herdr_already_lists_is_not_linked_again() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    fs::create_dir_all(target.parent().expect("parent")).expect("herdr dir");
    fs::write(&target, "[ui]\ncopy_on_select = true\n").expect("seed");

    let (program, log) = fake_herdr_with(
        home.path(),
        &FakeHerdr {
            list: format!("{}\n", listed(&manifest_path(home.path()))),
            ..FakeHerdr::default()
        },
    );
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
    assert!(
        output.stdout.contains("already linked: "),
        "{}",
        output.stdout
    );
    assert!(links(&log).is_empty(), "{:?}", herdr_calls(&log));
}

#[test]
fn a_failed_link_reports_the_json_error_and_keeps_the_manifest() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    fs::create_dir_all(target.parent().expect("parent")).expect("herdr dir");
    fs::write(&target, "[ui]\ncopy_on_select = true\n").expect("seed");

    let (program, log) = fake_herdr_with(
        home.path(),
        &FakeHerdr {
            link_status: 1,
            link_body: "{\"error\":{\"code\":\"plugin_manifest_not_found\",\"message\":\"manifest is missing\"}}".to_string(),
            ..FakeHerdr::default()
        },
    );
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

    assert_eq!(output.code, 2, "{}", output.stderr);
    assert!(
        output.stderr.contains("plugin_manifest_not_found"),
        "Herdr's JSON error must be reported: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("manifest is missing"),
        "{}",
        output.stderr
    );
    assert!(
        manifest_path(home.path()).exists(),
        "the manifest stays on disk for inspection"
    );
    assert_eq!(
        reloads(&log),
        ["server reload-config"],
        "the written keybinding is reloaded even though the link failed"
    );
}

#[test]
fn a_users_bindings_survive_and_only_one_quorgi_entry_is_added() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    fs::create_dir_all(target.parent().expect("parent")).expect("herdr dir");

    let original = concat!(
        "[keys]\n",
        "prefix = \"ctrl+b\"\n",
        "\n",
        "[[keys.command]]\n",
        "key = \"prefix+s\"\n",
        "command = \"workspace list\"\n",
        "\n",
        "[[keys.command]]\n",
        "key = \"prefix+t\"\n",
        "type = \"popup\"\n",
        "command = \"top\"\n",
        "width = 80\n",
    );
    fs::write(&target, original).expect("seed");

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

    assert!(written.starts_with(original), "{written}");
    assert!(written.contains("prefix = \"ctrl+b\"\n"), "{written}");
    assert!(written.contains("key = \"prefix+s\"\n"), "{written}");
    assert!(written.contains("key = \"prefix+t\"\n"), "{written}");
    assert_eq!(written.matches(KEYBINDING).count(), 3, "{written}");
    assert_eq!(
        written.matches("command = \"quorgi.open\"").count(),
        1,
        "a second binding would be a duplicate: {written}"
    );
}

#[test]
fn a_plugin_dir_flag_moves_the_manifest() {
    let home = temp_home();
    two_accounts(home.path());
    let target = herdr_target(home.path());
    let directory = home.path().join("custom-plugin");
    let manifest = directory.join(plugin::MANIFEST_FILE);

    let (program, _log) = fake_herdr(home.path(), 0, "");
    let output = run_env(
        home.path(),
        &[
            "setup",
            "--apply",
            "--config",
            target.to_str().expect("utf8"),
            "--plugin-dir",
            directory.to_str().expect("utf8"),
        ],
        &[("QUORGI_HERDR", program.to_str().expect("utf8"))],
    );

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(manifest.exists(), "{}", output.stdout);
    assert!(
        !plugin_dir(home.path()).exists(),
        "the default must not be used"
    );
    assert!(
        output
            .stdout
            .contains(&format!("manifest: {}", manifest.display())),
        "{}",
        output.stdout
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
