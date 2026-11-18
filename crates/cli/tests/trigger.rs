//! The tab bar's one implicit query, as two real processes see it.
//!
//! Every case runs the real binary against a temporary `QUORGI_HOME` and a loopback
//! endpoint. "A child really ran" is never inferred from the absence of an error: it
//! is the endpoint's own hit counter moving, or `observed_at` advancing on disk.
//! "The parent did not wait" is wall time against an endpoint that deliberately
//! sleeps, and "the child wrote nothing into the line" is the exact bytes of stdout.

mod support;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use jiff::Timestamp;

use quorgi_core::clock::SystemClock;
use quorgi_core::domain::{AccountId, ProviderId, Snapshot, Status, Window, WindowKind};
use quorgi_core::lock::AccountLock;
use quorgi_core::store::SnapshotStore;
use support::{Server, fixture, fixture_text, run, temp_home};

const USAGE_PATH: &str = "/api/codex/usage";

/// How long a test waits for a background child before calling it absent.
const DEADLINE: Duration = Duration::from_secs(15);

/// Long enough for a spawned child to reach a loopback endpoint if one was spawned.
const GRACE: Duration = Duration::from_millis(500);

/// A config with Codex accounts pointed at one endpoint.
///
/// The interval is zero so a test never mistakes "the interval said no" for "no child
/// was started"; the TTL is five minutes, so only the seeded dates decide staleness.
fn write_config(home: &Path, base_url: &str, ids: &[&str], trigger_refresh: bool) {
    let accounts: Vec<(&str, &str)> = ids.iter().map(|id| (*id, base_url)).collect();
    write_config_with(home, &accounts, trigger_refresh);
}

/// The same config, with each account pointed at its own endpoint.
fn write_config_with(home: &Path, accounts: &[(&str, &str)], trigger_refresh: bool) {
    let mut text = format!(
        concat!(
            "[tabbar]\n",
            "trigger_refresh = {}\n",
            "\n",
            "[providers.codex]\n",
            "min_interval_secs = 0\n",
            "ttl_secs = 300\n",
            "\n",
        ),
        trigger_refresh
    );

    for (id, base_url) in accounts {
        text.push_str(&format!(
            concat!(
                "[[accounts]]\n",
                "id = \"{id}\"\n",
                "provider = \"codex\"\n",
                "label = \"{id}\"\n",
                "credential = {{ kind = \"file\", name = \"{credential}\" }}\n",
                "options = {{ base_url = \"{base_url}\" }}\n",
                "\n",
            ),
            id = id,
            credential = fixture("ok-full", "auth.json").display(),
            base_url = base_url,
        ));
    }

    fs::write(home.join("config.toml"), text).expect("write config");
}

fn at(seconds_ago: i64) -> Timestamp {
    Timestamp::from_second(Timestamp::now().as_second() - seconds_ago).expect("timestamp")
}

/// Writes a stored snapshot directly, with the observation time the test wants.
fn seed(home: &Path, id: &str, left: f64, observed_at: Timestamp) {
    let snapshot = Snapshot {
        account: AccountId::new(id),
        provider: ProviderId::new("codex"),
        status: Status::Ok,
        plan: Some("pro".to_string()),
        windows: vec![Window {
            id: "5h".to_string(),
            name: "5h".to_string(),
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
        observed_at: Some(observed_at),
        source_time: None,
        error: None,
    };

    SnapshotStore::new(home.join("cache/snapshots"))
        .save(&snapshot)
        .expect("seed the snapshot");
}

fn stored(home: &Path, id: &str) -> Snapshot {
    SnapshotStore::new(home.join("cache/snapshots"))
        .load(&AccountId::new(id))
        .unwrap_or_else(|| panic!("no stored snapshot for {id}"))
}

/// Adds `[tabbar] accounts`, the display subset and its order.
fn list_in_tabbar(home: &Path, ids: &[&str]) {
    let path = home.join("config.toml");
    let listed = ids
        .iter()
        .map(|id| format!("\"{id}\""))
        .collect::<Vec<_>>()
        .join(", ");

    fs::write(
        &path,
        fs::read_to_string(&path)
            .expect("the config just written")
            .replace(
                "[tabbar]\ntrigger_refresh = true",
                &format!("[tabbar]\ntrigger_refresh = true\naccounts = [{listed}]"),
            ),
    )
    .expect("write config");
}

/// Polls until `condition` holds. The deadline is a test failure, never a hang.
fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_stale_account_is_refreshed_after_the_old_line_is_printed() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(home.path(), &server.base_url(), &["codex-work"], true);
    let seeded_at = at(600);
    seed(home.path(), "codex-work", 57.0, seeded_at);

    let output = run(home.path(), &["tabbar"]);

    // The line is the stored value, byte for byte: the child was started after it.
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CX 57% ~\n");
    assert!(output.stderr.is_empty(), "stderr: {}", output.stderr);

    // The endpoint is the witness that a child existed, and the snapshot moving is
    // the witness that the child finished the refresh it was started for.
    wait_for("the background child to reach the endpoint", || {
        server.path_hits(USAGE_PATH) >= 1
    });
    wait_for("the stored observation to move forward", || {
        stored(home.path(), "codex-work").observed_at > Some(seeded_at)
    });

    let refreshed = stored(home.path(), "codex-work");
    assert_eq!(refreshed.status, Status::Ok);
    assert_eq!(refreshed.account, AccountId::new("codex-work"));
}

#[cfg(unix)]
#[test]
fn herdr_killing_the_tab_bar_group_does_not_kill_the_refresh() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(home.path(), &server.base_url(), &["codex-work"], true);
    let seeded_at = at(600);
    seed(home.path(), "codex-work", 57.0, seeded_at);

    // Herdr runs a tab-bar command as its own process group leader.
    let child = support::spawn_in_own_group(home.path(), &["tabbar"]);
    let pgid = i32::try_from(child.id()).expect("the child pid fits an i32");
    let output = child.wait_with_output().expect("the tab bar command");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // Herdr 0.9.5 kills that group as soon as the command exits, to reap any
    // background descendants. The refresh must have left the group by then; if it
    // has not, this kill takes it down and the wait below fails.
    let _ = unsafe { libc::kill(-pgid, libc::SIGKILL) };

    wait_for("the refresh to survive the command group's kill", || {
        stored(home.path(), "codex-work").observed_at > Some(seeded_at)
    });
    assert!(server.path_hits(USAGE_PATH) >= 1);
}

#[test]
fn a_slow_endpoint_does_not_delay_the_line() {
    let home = temp_home();
    let server = Server::with_delay(
        200,
        fixture_text("ok-full", "usage.json"),
        Duration::from_secs(1),
    );
    write_config(home.path(), &server.base_url(), &["codex-work"], true);
    let seeded_at = at(600);
    seed(home.path(), "codex-work", 57.0, seeded_at);

    let started = Instant::now();
    let output = run(home.path(), &["tabbar"]);
    let elapsed = started.elapsed();

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CX 57% ~\n");
    assert!(
        elapsed < Duration::from_millis(500),
        "the line must not wait for a one-second endpoint (waited {elapsed:?})"
    );

    // The child did run; it simply did not get to answer this line. This also proves
    // the child holds none of the parent's pipes: `run` returns when the process
    // exits *and* every inherited write end is closed, so a child that inherited
    // stdout or stderr would have kept this call open for the full request.
    wait_for("the detached refresh to finish", || {
        stored(home.path(), "codex-work").observed_at > Some(seeded_at)
    });
    assert!(server.path_hits(USAGE_PATH) >= 1);
}

#[test]
fn a_fresh_account_starts_no_child() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(home.path(), &server.base_url(), &["codex-work"], true);
    let seeded_at = at(0);
    seed(home.path(), "codex-work", 57.0, seeded_at);

    let output = run(home.path(), &["tabbar"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CX 57%\n");

    // A child that existed would have reached this loopback endpoint by now.
    thread::sleep(GRACE);
    assert_eq!(server.hits(), 0, "fresh data is answered without a request");
    assert_eq!(
        stored(home.path(), "codex-work").observed_at,
        Some(seeded_at),
        "nothing rewrote the snapshot"
    );
}

#[test]
fn trigger_refresh_false_is_a_pure_read_again() {
    let home = temp_home();
    let server = Server::with_delay(
        200,
        fixture_text("ok-full", "usage.json"),
        Duration::from_secs(1),
    );
    write_config(home.path(), &server.base_url(), &["codex-work"], false);
    let seeded_at = at(600);
    seed(home.path(), "codex-work", 57.0, seeded_at);

    let started = Instant::now();
    let output = run(home.path(), &["tabbar"]);
    let elapsed = started.elapsed();

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CX 57% ~\n");
    assert!(output.stderr.is_empty(), "stderr: {}", output.stderr);
    assert!(
        elapsed < Duration::from_millis(500),
        "no waiting either way"
    );

    // A stale account with a slow endpoint: a child would be inside its request by
    // now, so zero hits after the grace period means no child was started.
    thread::sleep(GRACE);
    assert_eq!(server.hits(), 0, "the switch turns the implicit query off");
    assert_eq!(
        stored(home.path(), "codex-work").observed_at,
        Some(seeded_at),
        "nothing rewrote the snapshot"
    );
}

#[test]
fn a_held_lock_means_no_second_refresh_and_no_wait() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(home.path(), &server.base_url(), &["codex-work"], true);
    let seeded_at = at(600);
    seed(home.path(), "codex-work", 57.0, seeded_at);

    // Another process is already refreshing this account: the lock is the in-flight
    // marker, so the tab bar must not start a second one.
    let guard = AccountLock::acquire(
        &home.path().join("state/locks"),
        &AccountId::new("codex-work"),
        Duration::ZERO,
        &SystemClock,
    )
    .expect("acquire the account lock")
    .expect("nothing else holds it");

    let started = Instant::now();
    let output = run(home.path(), &["tabbar"]);
    let elapsed = started.elapsed();

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CX 57% ~\n");
    assert!(
        elapsed < Duration::from_millis(500),
        "a held lock is skipped, not waited for (waited {elapsed:?})"
    );

    thread::sleep(GRACE);
    assert_eq!(server.hits(), 0, "the lock holder does the requesting");
    assert_eq!(
        stored(home.path(), "codex-work").observed_at,
        Some(seeded_at)
    );

    // The lock is now free. A child started while it was held would be sitting in
    // `acquire`, and would refresh by itself the moment this drop lands. Nothing
    // arrives, so no child was started: the lock really was the reason for silence.
    drop(guard);
    thread::sleep(GRACE);
    assert_eq!(
        server.hits(),
        0,
        "no child was left waiting on the lock we just released"
    );
    assert_eq!(
        stored(home.path(), "codex-work").observed_at,
        Some(seeded_at)
    );

    // A call made now, with the lock free, does refresh — the silence above was the
    // lock and not a broken trigger.
    let again = run(home.path(), &["tabbar"]);
    assert_eq!(again.code, 0, "stderr: {}", again.stderr);
    wait_for("the refresh that the lock had blocked", || {
        stored(home.path(), "codex-work").observed_at > Some(seeded_at)
    });
    assert!(server.path_hits(USAGE_PATH) >= 1);
}

#[test]
fn each_stale_account_is_refreshed_once_per_call() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(
        home.path(),
        &server.base_url(),
        &["codex-one", "codex-two"],
        true,
    );
    let seeded_at = at(600);
    seed(home.path(), "codex-one", 57.0, seeded_at);
    seed(home.path(), "codex-two", 89.0, seeded_at);

    let output = run(home.path(), &["tabbar"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CO 57% ~ · CT 89% ~\n");

    wait_for("both accounts to be refreshed", || {
        stored(home.path(), "codex-one").observed_at > Some(seeded_at)
            && stored(home.path(), "codex-two").observed_at > Some(seeded_at)
    });

    // One usage request per account, and no third from a duplicate spawn.
    thread::sleep(GRACE);
    assert_eq!(
        server.path_hits(USAGE_PATH),
        2,
        "two stale accounts, two children"
    );
}

#[test]
fn only_the_accounts_the_line_shows_are_refreshed() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(
        home.path(),
        &server.base_url(),
        &["codex-one", "codex-two", "codex-three"],
        true,
    );
    list_in_tabbar(home.path(), &["codex-one", "codex-two"]);
    let seeded_at = at(600);
    seed(home.path(), "codex-one", 57.0, seeded_at);
    seed(home.path(), "codex-two", 89.0, seeded_at);
    seed(home.path(), "codex-three", 12.0, seeded_at);

    let output = run(home.path(), &["tabbar"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CO 57% ~ · CT 89% ~\n");

    wait_for("the two shown accounts to be refreshed", || {
        stored(home.path(), "codex-one").observed_at > Some(seeded_at)
            && stored(home.path(), "codex-two").observed_at > Some(seeded_at)
    });

    // The third account is declared but not selected, so it is not on the line and
    // has no business costing a refresh: two shown accounts, two children.
    thread::sleep(GRACE);
    assert_eq!(
        server.path_hits(USAGE_PATH),
        2,
        "only the accounts the selection renders may be refreshed"
    );
    assert_eq!(
        stored(home.path(), "codex-three").observed_at,
        Some(seeded_at),
        "an account the tab bar does not show is never refreshed by it"
    );
}

#[test]
fn an_account_the_line_never_reaches_is_not_refreshed() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(
        home.path(),
        &server.base_url(),
        &["codex-one", "codex-two", "codex-three"],
        true,
    );
    let seeded_at = at(600);
    seed(home.path(), "codex-one", 57.0, seeded_at);
    seed(home.path(), "codex-two", 89.0, seeded_at);
    seed(home.path(), "codex-three", 12.0, seeded_at);

    // The default `max_accounts = 2`: the third account is stale but never rendered.
    let output = run(home.path(), &["tabbar"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "CO 57% ~ · CT 89% ~\n");

    wait_for("the two rendered accounts to be refreshed", || {
        stored(home.path(), "codex-one").observed_at > Some(seeded_at)
            && stored(home.path(), "codex-two").observed_at > Some(seeded_at)
    });

    thread::sleep(GRACE);
    assert_eq!(
        server.path_hits(USAGE_PATH),
        2,
        "the line shows two accounts, so only two children may exist"
    );
    assert_eq!(
        stored(home.path(), "codex-three").observed_at,
        Some(seeded_at),
        "an account behind the line limit is not refreshed"
    );
}

#[test]
fn an_account_with_no_snapshot_yet_is_still_refreshed() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(home.path(), &server.base_url(), &["codex-never"], true);

    let output = run(home.path(), &["tabbar"]);

    // Nothing stored means no numbers to print, but the account is in the selection and
    // has never been observed: that is precisely what the implicit query is for, and the
    // line says so rather than leaving the slot blank.
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(output.stdout, "quorgi: no data yet\n");

    wait_for("the first snapshot to appear", || {
        SnapshotStore::new(home.path().join("cache/snapshots"))
            .load(&AccountId::new("codex-never"))
            .is_some()
    });
}

#[test]
fn the_same_account_listed_twice_is_refreshed_once() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(home.path(), &server.base_url(), &["codex-work"], true);
    list_in_tabbar(home.path(), &["codex-work", "codex-work"]);
    let seeded_at = at(600);
    seed(home.path(), "codex-work", 57.0, seeded_at);

    let output = run(home.path(), &["tabbar"]);
    assert_eq!(output.code, 0, "stderr: {}", output.stderr);

    wait_for("the one account to be refreshed", || {
        stored(home.path(), "codex-work").observed_at > Some(seeded_at)
    });
    thread::sleep(GRACE);
    assert_eq!(
        server.path_hits(USAGE_PATH),
        1,
        "one account is one refresh, however often it is listed"
    );
}

#[test]
fn a_failing_child_changes_neither_the_bytes_nor_the_exit_code() {
    let home = temp_home();
    let server = Server::with_status(401, "{\"error\":{\"message\":\"bad token\"}}");
    write_config(home.path(), &server.base_url(), &["codex-work"], true);
    let seeded_at = at(600);
    seed(home.path(), "codex-work", 57.0, seeded_at);

    let output = run(home.path(), &["tabbar"]);

    assert_eq!(output.code, 0, "a failed refresh is not a failed tab bar");
    assert_eq!(output.stdout, "CX 57% ~\n", "the old value is still shown");
    assert!(output.stderr.is_empty(), "stderr: {}", output.stderr);

    // The child's failure is observable where it belongs: in the snapshot, which now
    // carries the rejected credential and keeps the observation time of the numbers.
    wait_for("the child to record its failure", || {
        stored(home.path(), "codex-work").status == Status::Unauthenticated
    });
    let failed = stored(home.path(), "codex-work");
    assert_eq!(
        failed.observed_at,
        Some(seeded_at),
        "numbers are not erased"
    );
    assert_eq!(failed.windows[0].remaining_percent, Some(57.0));
}

/// `state.json` as JSON, for asserting which attempt records survived.
///
/// The accounts live under their own key: the file also carries the public-IP memo,
/// which belongs to no account.
fn coordination_state(home: &Path) -> serde_json::Value {
    serde_json::from_str(
        &fs::read_to_string(home.join("state/state.json")).expect("state file on disk"),
    )
    .expect("parseable state")
}

/// The recorded attempt moment for one account, which must exist and be non-null.
fn last_attempt_at(state: &serde_json::Value, id: &str) -> Timestamp {
    let record = &state["accounts"][id];
    record["last_attempt_at"]
        .as_str()
        .unwrap_or_else(|| panic!("no last_attempt_at for {id}: {record}"))
        .parse()
        .expect("timestamp")
}

#[test]
fn concurrent_refreshes_of_two_accounts_keep_both_attempt_records() {
    let home = temp_home();
    let server = Server::with_delay(
        200,
        fixture_text("ok-full", "usage.json"),
        Duration::from_millis(500),
    );
    write_config(
        home.path(),
        &server.base_url(),
        &["codex-one", "codex-two"],
        true,
    );
    let seeded_at = at(600);
    seed(home.path(), "codex-one", 57.0, seeded_at);
    seed(home.path(), "codex-two", 89.0, seeded_at);

    // Both processes are started back to back and both spend 500ms inside their own
    // refresh, so each loads the shared state before the other has recorded anything.
    let first = support::spawn(home.path(), &["get", "codex-one"]);
    let second = support::spawn(home.path(), &["get", "codex-two"]);

    let first = first.wait_with_output().expect("the first refresh");
    let second = second.wait_with_output().expect("the second refresh");
    assert_eq!(
        first.status.code(),
        Some(0),
        "first stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        second.status.code(),
        Some(0),
        "second stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );

    // Each process replaced only its own entry: neither account's attempt was rolled
    // back by the other process's write.
    let state = coordination_state(home.path());
    let one = last_attempt_at(&state, "codex-one");
    let two = last_attempt_at(&state, "codex-two");
    assert!(one > seeded_at, "codex-one recorded its attempt");
    assert!(two > seeded_at, "codex-two recorded its attempt");

    // The snapshots are the independent witness that both refreshes really ran.
    assert!(
        stored(home.path(), "codex-one").observed_at > Some(seeded_at),
        "codex-one's snapshot advanced"
    );
    assert!(
        stored(home.path(), "codex-two").observed_at > Some(seeded_at),
        "codex-two's snapshot advanced"
    );
    assert_eq!(
        server.path_hits(USAGE_PATH),
        2,
        "two accounts, two requests: the state lock serialises bookkeeping, not refreshes"
    );
}

#[test]
fn a_failed_accounts_backoff_survives_a_concurrent_success() {
    let home = temp_home();
    let healthy = Server::with_delay(
        200,
        fixture_text("ok-full", "usage.json"),
        Duration::from_millis(500),
    );
    let rejecting = Server::with_delay(
        401,
        "{\"error\":{\"message\":\"bad token\"}}",
        Duration::from_millis(500),
    );
    write_config_with(
        home.path(),
        &[
            ("codex-one", &healthy.base_url()),
            ("codex-two", &rejecting.base_url()),
        ],
        true,
    );
    let seeded_at = at(600);
    seed(home.path(), "codex-one", 57.0, seeded_at);
    seed(home.path(), "codex-two", 89.0, seeded_at);

    let succeeding = support::spawn(home.path(), &["get", "codex-one"]);
    let failing = support::spawn(home.path(), &["get", "codex-two"]);

    let succeeding = succeeding.wait_with_output().expect("the success");
    let failing = failing.wait_with_output().expect("the failure");
    assert_eq!(
        succeeding.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&succeeding.stderr)
    );
    assert_eq!(
        failing.status.code(),
        Some(0),
        "an implicit refusal is not a failed command: {}",
        String::from_utf8_lossy(&failing.stderr)
    );

    // The failure record is the fragile one: if the succeeding process wrote back an
    // older copy of the map, codex-two would look eligible again on the next tick.
    let state = coordination_state(home.path());
    assert_eq!(
        state["accounts"]["codex-one"]["backoff_level"], 0,
        "{state}"
    );
    assert_eq!(
        state["accounts"]["codex-two"]["backoff_level"], 1,
        "the failure record survived the other account's success: {state}"
    );
    assert!(
        last_attempt_at(&state, "codex-two") > seeded_at,
        "the failed attempt was recorded"
    );
    let failed_at: Timestamp = state["accounts"]["codex-two"]["last_failure_at"]
        .as_str()
        .unwrap_or_else(|| panic!("no last_failure_at: {state}"))
        .parse()
        .expect("timestamp");
    assert!(failed_at > seeded_at, "the failure time moved forward");

    // And the outcomes landed in the snapshots: one advanced, one kept its numbers.
    assert!(stored(home.path(), "codex-one").observed_at > Some(seeded_at));
    let rejected = stored(home.path(), "codex-two");
    assert_eq!(rejected.status, Status::Unauthenticated);
    assert_eq!(rejected.observed_at, Some(seeded_at));
}
