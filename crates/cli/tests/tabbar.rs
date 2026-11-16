//! `quorgi tabbar` as a process: one line of bytes, no network, no credentials.
//!
//! Every test runs the real binary against a temporary `QUORGI_HOME`. Snapshots are
//! written as JSON files directly, because the tab bar must render whatever is stored
//! and nothing else; the replay endpoint only ever counts connections, which must stay
//! at zero. The implicit refresh has its own file (`trigger.rs`), because these cases
//! are about bytes: every config here turns it off explicitly.

use std::fs;
use std::path::Path;

use jiff::Timestamp;

use quorgi_core::domain::{AccountId, ErrorInfo, ProviderId, Snapshot, Status, Window, WindowKind};

mod support;

use support::{run, run_env, temp_home};

fn write_config(home: &Path, body: &str) {
    fs::write(home.join("config.toml"), body).expect("write config");
}

fn window(used: f64, left: f64) -> Window {
    Window {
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
        used_percent: Some(used),
        remaining_percent: Some(left),
    }
}

fn snapshot(account: &str, status: Status, left: f64, observed: Timestamp) -> Snapshot {
    Snapshot {
        account: AccountId::new(account),
        provider: ProviderId::new("codex"),
        status,
        plan: None,
        windows: vec![window(100.0 - left, left)],
        balances: Vec::new(),
        unlimited: false,
        reset_cards: None,
        observed_at: Some(observed),
        source_time: None,
        error: match status {
            Status::Ok => None,
            _ => Some(ErrorInfo::new("provider rejected the credential")),
        },
    }
}

fn write_snapshot(home: &Path, snapshot: &Snapshot) {
    let dir = home.join("cache/snapshots");
    fs::create_dir_all(&dir).expect("snapshot directory");
    let text = serde_json::to_string(snapshot).expect("serialise the snapshot");
    fs::write(dir.join(format!("{}.json", snapshot.account)), text).expect("write the snapshot");
}

fn seconds_ago(seconds: i64) -> Timestamp {
    Timestamp::from_second(Timestamp::now().as_second() - seconds)
        .expect("a timestamp inside the supported range")
}

/// The three accounts every case shares. The implicit refresh is off here on purpose:
/// these cases are about bytes, and a background child would make them depend on
/// timing and on a socket. `trigger.rs` is where the refresh itself is tested.
const THREE_ACCOUNTS: &str = r#"
[tabbar]
trigger_refresh = false

[providers.codex]
ttl_secs = 300

[[accounts]]
id = "codex-main"
provider = "codex"
label = "Codex CLI"

[[accounts]]
id = "glm-work"
provider = "zai"
label = "GLM"

[[accounts]]
id = "codex-old"
provider = "codex"
label = "Codex Old"
"#;

/// The render cases add their own `[tabbar]` keys without writing a second table.
fn with_tabbar(settings: &str) -> String {
    THREE_ACCOUNTS.replace(
        "[tabbar]\ntrigger_refresh = false",
        &format!("[tabbar]\ntrigger_refresh = false\n{settings}"),
    )
}

/// The two snapshots every case shares: one fresh, one twelve minutes old.
fn fresh_and_stale_snapshots(home: &Path) {
    write_snapshot(
        home,
        &snapshot("codex-main", Status::Ok, 57.0, seconds_ago(0)),
    );
    write_snapshot(
        home,
        &snapshot("glm-work", Status::Ok, 95.0, seconds_ago(720)),
    );
}

/// Both accounts in the shared configuration, one fresh and one stale.
fn two_accounts(home: &Path) {
    write_config(home, THREE_ACCOUNTS);
    fresh_and_stale_snapshots(home);
}

/// The narrow case: a third, failed account is in the running, but only six columns
/// survive the ladder.
fn three_accounts_narrow(home: &Path) {
    write_config(home, &with_tabbar("max_accounts = 3\nbudget_cells = 8"));
    fresh_and_stale_snapshots(home);
    write_snapshot(
        home,
        &snapshot("codex-old", Status::Unauthenticated, 12.0, seconds_ago(0)),
    );
}

#[test]
fn the_default_two_account_line_is_exactly_these_bytes() {
    let home = temp_home();
    two_accounts(home.path());

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CX 57% · GLM 95% ~\n");
    assert!(output.stderr.is_empty(), "stderr: {}", output.stderr);
}

#[test]
fn three_snapshots_and_a_narrow_budget_are_exactly_these_bytes() {
    let home = temp_home();
    three_accounts_narrow(home.path());

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CC 57%\n");
}

#[test]
fn the_line_is_plain_text_with_no_escape_bytes() {
    let home = temp_home();
    three_accounts_narrow(home.path());

    let output = run(home.path(), &["tabbar"]);

    assert!(!output.stdout.contains('\u{1b}'), "{:?}", output.stdout);
    assert!(!output.stdout.contains('\r'), "{:?}", output.stdout);
    assert_eq!(output.stdout.lines().count(), 1);
}

#[test]
fn no_credential_is_read_and_no_connection_is_made() {
    let home = temp_home();
    let server = support::Server::start("{}");
    write_config(
        home.path(),
        &format!(
            concat!(
                "[tabbar]\n",
                "trigger_refresh = false\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-main\"\n",
                "provider = \"codex\"\n",
                "label = \"Codex CLI\"\n",
                "credential = {{ kind = \"file\", name = \"/nonexistent/quorgi-tabbar-credential.json\" }}\n",
                "options = {{ base_url = \"{}\" }}\n",
            ),
            server.base_url()
        ),
    );
    write_snapshot(
        home.path(),
        &snapshot("codex-main", Status::Ok, 57.0, seconds_ago(0)),
    );

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CX 57%\n");
    assert_eq!(server.hits(), 0, "the tab bar must never open a socket");
    assert!(
        !home.path().join("secrets.toml").exists(),
        "a read must not create the secret store"
    );
}

#[test]
fn a_home_with_no_config_names_the_state_in_its_one_line() {
    let home = temp_home();

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(
        output.stdout, "quorgi: no config · setup\n",
        "a tab slot holding nothing says nothing: {}",
        output.stdout
    );
    assert!(
        output.stderr.is_empty(),
        "the line is the whole message here: {}",
        output.stderr
    );
}

#[test]
fn a_config_with_no_accounts_names_the_state_in_its_one_line() {
    let home = temp_home();
    write_config(home.path(), "[tabbar]\ntrigger_refresh = false\n");

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(
        output.stdout, "quorgi: no accounts · add\n",
        "stdout: {}",
        output.stdout
    );
}

#[test]
fn accounts_nobody_has_observed_yet_say_so_instead_of_nothing() {
    let home = temp_home();
    write_config(home.path(), THREE_ACCOUNTS);

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(
        output.stdout, "quorgi: no data yet\n",
        "a line with no account in it is still a line: {}",
        output.stdout
    );
}

#[test]
fn a_configured_budget_of_zero_stays_silent() {
    let home = temp_home();
    write_config(
        home.path(),
        concat!(
            "[tabbar]\n",
            "trigger_refresh = false\n",
            "budget_cells = 0\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
        ),
    );

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        output.stdout.is_empty(),
        "a budget of zero asks for no line, and the fallback honours it: {}",
        output.stdout
    );
}

#[test]
fn an_account_without_a_snapshot_is_skipped_without_a_placeholder() {
    let home = temp_home();
    write_config(home.path(), THREE_ACCOUNTS);
    write_snapshot(
        home.path(),
        &snapshot("glm-work", Status::Ok, 95.0, seconds_ago(0)),
    );

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "GLM 95%\n");
}

#[test]
fn every_account_failing_or_stale_is_still_exit_zero() {
    let home = temp_home();
    write_config(
        home.path(),
        concat!(
            "[tabbar]\n",
            "trigger_refresh = false\n",
            "\n",
            "[providers.codex]\n",
            "ttl_secs = 1\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-main\"\n",
            "provider = \"codex\"\n",
            "label = \"Codex CLI\"\n",
            "\n",
            "[[accounts]]\n",
            "id = \"glm-work\"\n",
            "provider = \"zai\"\n",
            "label = \"GLM\"\n",
            "\n",
            "[providers.zai]\n",
            "ttl_secs = 1\n",
        ),
    );
    write_snapshot(
        home.path(),
        &snapshot(
            "codex-main",
            Status::Unauthenticated,
            57.0,
            seconds_ago(600),
        ),
    );
    write_snapshot(
        home.path(),
        &snapshot("glm-work", Status::Unavailable, 95.0, seconds_ago(600)),
    );

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CX 57% auth! ~ · GLM 95% ! ~\n");
}

#[test]
fn an_account_template_overrides_the_default_line() {
    let home = temp_home();
    write_config(
        home.path(),
        &with_tabbar(
            "accounts = [\"codex-main\", \"glm-work\"]\nformats = { codex-main = \"{short} {bars}\" }",
        ),
    );
    fresh_and_stale_snapshots(home.path());

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CX ▅ · GLM 95% ~\n");
}

#[test]
fn the_accounts_list_selects_the_subset_and_its_order() {
    let home = temp_home();
    write_config(
        home.path(),
        &with_tabbar("accounts = [\"glm-work\", \"codex-main\"]"),
    );
    fresh_and_stale_snapshots(home.path());
    write_snapshot(
        home.path(),
        &snapshot("codex-old", Status::Ok, 12.0, seconds_ago(0)),
    );

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "GLM 95% ~ · CX 57%\n");
    assert!(output.stderr.is_empty(), "stderr: {}", output.stderr);
}

#[test]
fn show_stale_false_drops_the_tilde() {
    let home = temp_home();
    write_config(home.path(), &with_tabbar("show_stale = false"));
    fresh_and_stale_snapshots(home.path());

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CX 57% · GLM 95%\n");
}

#[test]
fn a_custom_format_is_rendered_for_every_account() {
    let home = temp_home();
    write_config(
        home.path(),
        &with_tabbar("default_format = \"{account} {primary.used}\""),
    );
    fresh_and_stale_snapshots(home.path());

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "Codex CLI 43% · GLM 5% ~\n");
}

#[test]
fn the_terminal_width_does_not_change_the_bytes() {
    let home = temp_home();
    three_accounts_narrow(home.path());

    let narrow = run_env(home.path(), &["tabbar"], &[("COLUMNS", "10")]);
    let wide = run_env(home.path(), &["tabbar"], &[("COLUMNS", "1000")]);

    assert_eq!(narrow.code, 0, "stderr: {}", narrow.stderr);
    assert_eq!(wide.code, 0, "stderr: {}", wide.stderr);
    assert_eq!(narrow.stdout, wide.stdout);
}

#[test]
fn an_unknown_tabbar_setting_names_the_field_the_value_and_the_line() {
    let home = temp_home();
    let path = home.path().join("config.toml");
    write_config(
        home.path(),
        concat!("[tabbar]\n", "budget_cells = 32\n", "interval_secs = 30\n",),
    );

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(
        output.code, 0,
        "the line is the surface, so a config error still prints one: {}",
        output.stderr
    );
    assert_eq!(
        output.stdout, "quorgi: invalid config · doctor\n",
        "stdout: {}",
        output.stdout
    );
    assert!(
        output.stderr.contains(&path.display().to_string()),
        "the detail goes where Herdr keeps a log: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("line: 3"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("tabbar.interval_secs"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("budget_cells"),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn a_wrongly_typed_budget_names_the_field_and_the_line() {
    let home = temp_home();
    write_config(home.path(), "[tabbar]\nbudget_cells = \"wide\"\n");

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(
        output.stdout, "quorgi: invalid config · doctor\n",
        "stdout: {}",
        output.stdout
    );
    assert!(
        output.stderr.contains("tabbar.budget_cells"),
        "stderr: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("line: 2"),
        "stderr: {}",
        output.stderr
    );
}

#[test]
fn an_account_listed_but_never_declared_is_a_config_error() {
    let home = temp_home();
    write_config(
        home.path(),
        concat!(
            "[tabbar]\n",
            "accounts = [\"codex-work\", \"ghost\"]\n",
            "\n",
            "[[accounts]]\n",
            "id = \"codex-work\"\n",
            "provider = \"codex\"\n",
        ),
    );

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(
        output.stdout, "quorgi: invalid config · doctor\n",
        "stdout: {}",
        output.stdout
    );
    assert!(
        output.stderr.contains("tabbar.accounts[1]"),
        "stderr: {}",
        output.stderr
    );
    assert!(output.stderr.contains("ghost"), "stderr: {}", output.stderr);
    assert!(
        output.stderr.contains("codex-work"),
        "the diagnostic lists the configured ids: {}",
        output.stderr
    );
}

#[test]
fn tabbar_takes_no_arguments() {
    let home = temp_home();

    let output = run(home.path(), &["tabbar", "--json"]);

    assert_eq!(output.code, 2);
    assert!(output.stdout.is_empty(), "stdout: {}", output.stdout);
    assert!(
        output.stderr.contains("tabbar"),
        "stderr: {}",
        output.stderr
    );
}
