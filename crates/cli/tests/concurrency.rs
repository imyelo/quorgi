//! Concurrency and freshness as two real processes see them.
//!
//! Every case here runs the real binary against a temporary `QUORGI_HOME` and a
//! loopback endpoint; none of them simulates concurrency with threads alone. "Only
//! one refresh happened" is asserted from the endpoint's own per-path counters, not
//! inferred from the outputs.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output as ProcessOutput};
use std::thread;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use quorgi_core::clock::SystemClock;
use quorgi_core::domain::{AccountId, ProviderId, Snapshot, Status, Window, WindowKind};
use quorgi_core::lock::AccountLock;
use quorgi_core::store::SnapshotStore;
use support::{Server, fixture, fixture_text};
use tempfile::TempDir;

const USAGE_PATH: &str = "/api/codex/usage";
const RESET_CARDS_PATH: &str = "/api/codex/rate-limit-reset-credits";

struct Captured {
    code: i32,
    stdout: String,
    stderr: String,
}

fn spawn(home: &Path, arguments: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_quorgi"))
        .args(arguments)
        .env("QUORGI_HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("XDG_STATE_HOME")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("starting the quorgi binary")
}

fn capture(output: ProcessOutput) -> Captured {
    Captured {
        code: output.status.code().expect("the binary exits with a code"),
        stdout: String::from_utf8(output.stdout).expect("utf8 on stdout"),
        stderr: String::from_utf8(output.stderr).expect("utf8 on stderr"),
    }
}

fn run(home: &Path, arguments: &[&str]) -> Captured {
    let child = spawn(home, arguments);
    capture(child.wait_with_output().expect("running the quorgi binary"))
}

fn temp_home() -> TempDir {
    TempDir::new().expect("temp dir")
}

/// A config with Codex limits written out explicitly, as the coordination cases
/// require: the tests never lean on the adapter defaults by accident.
fn write_config(home: &Path, base_url: &str, credential: &Path) {
    write_config_with_limits(home, base_url, credential, 60, 300);
}

fn write_config_with_limits(
    home: &Path,
    base_url: &str,
    credential: &Path,
    min_interval_secs: u64,
    ttl_secs: u64,
) {
    fs::write(
        home.join("config.toml"),
        format!(
            concat!(
                "[providers.codex]\n",
                "min_interval_secs = {}\n",
                "ttl_secs = {}\n",
                "\n",
                "[[accounts]]\n",
                "id = \"codex-work\"\n",
                "provider = \"codex\"\n",
                "credential = {{ kind = \"file\", name = \"{}\" }}\n",
                "options = {{ base_url = \"{}\" }}\n",
            ),
            min_interval_secs,
            ttl_secs,
            credential.display(),
            base_url,
        ),
    )
    .expect("write config");
}

/// Writes a healthy snapshot dated before now, without going through a refresh, so
/// the coordination state starts empty.
fn seed_ok_snapshot(home: &Path, observed_at: Timestamp) {
    let snapshot = Snapshot {
        account: AccountId::new("codex-work"),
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
            used_percent: Some(42.0),
            remaining_percent: Some(58.0),
        }],
        balance: None,
        reset_cards: None,
        observed_at: Some(observed_at),
        source_time: None,
        error: None,
    };

    SnapshotStore::new(home.join("cache/snapshots"))
        .save(&snapshot)
        .expect("seed the snapshot");
}

fn snapshot_file(home: &Path) -> PathBuf {
    home.join("cache/snapshots/codex-work.json")
}

fn read_snapshot(home: &Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(snapshot_file(home)).expect("snapshot on disk"))
        .expect("parseable snapshot")
}

fn envelope(captured: &Captured) -> serde_json::Value {
    serde_json::from_str(&captured.stdout).expect("json on stdout")
}

fn directory_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("directory")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

/// Every path below `root` whose name looks like an atomic-write leftover.
fn temporary_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![root.to_path_buf()];

    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().contains(".tmp."))
            {
                found.push(path);
            }
        }
    }

    found
}

#[test]
fn crd_09_two_real_processes_refresh_the_same_account_once() {
    let home = temp_home();
    let server = Server::with_delay(
        200,
        fixture_text("ok-full", "usage.json"),
        Duration::from_millis(500),
    );
    write_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );

    // Start the second process only once the first one is inside its refresh, so the
    // two are genuinely concurrent rather than merely scheduled near each other.
    let first_spawned = Instant::now();
    let first = spawn(home.path(), &["refresh", "--json"]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while server.path_hits(USAGE_PATH) == 0 {
        assert!(
            Instant::now() < deadline,
            "the first refresh never reached the endpoint"
        );
        thread::sleep(Duration::from_millis(2));
    }
    let second = spawn(home.path(), &["refresh", "--json"]);

    let (first, second) = thread::scope(|scope| {
        let a = scope.spawn(move || {
            let output = first.wait_with_output().expect("first process");
            (capture(output), first_spawned.elapsed())
        });
        let b = scope.spawn(move || {
            let at = Instant::now();
            let output = second.wait_with_output().expect("second process");
            (capture(output), at.elapsed())
        });
        (a.join().expect("first"), b.join().expect("second"))
    });
    let (first, _first_elapsed) = first;
    let (second, second_elapsed) = second;

    assert_eq!(first.code, 0, "first stderr: {}", first.stderr);
    assert_eq!(second.code, 0, "second stderr: {}", second.stderr);

    // The endpoint is the witness: one refresh, which is one request per endpoint.
    assert_eq!(server.path_hits(USAGE_PATH), 1, "usage requested once");
    assert_eq!(
        server.path_hits(RESET_CARDS_PATH),
        1,
        "reset cards requested once"
    );
    assert_eq!(server.hits(), 2, "exactly two requests in total");

    // The second process was started while the first held the lock, so it had to wait
    // for that refresh instead of fast-pathing through the interval gate.
    assert!(
        second_elapsed >= Duration::from_millis(400),
        "the second process waited for the lock (elapsed {second_elapsed:?})"
    );

    let a = envelope(&first);
    let b = envelope(&second);
    assert_eq!(
        a["accounts"][0]["observed_at"], b["accounts"][0]["observed_at"],
        "both outputs describe the same observation"
    );
    assert_eq!(a["accounts"][0]["status"], "ok");

    assert_eq!(
        directory_names(&home.path().join("cache/snapshots")),
        ["codex-work.json"],
        "one snapshot, no leftovers"
    );
    assert!(
        temporary_files(home.path()).is_empty(),
        "temporary files: {:?}",
        temporary_files(home.path())
    );
}

#[test]
fn crd_10_a_get_during_a_refresh_waits_and_returns_the_new_value() {
    let home = temp_home();
    let server = Server::with_delay(
        200,
        fixture_text("ok-full", "usage.json"),
        Duration::from_millis(500),
    );
    write_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );

    let refreshing = spawn(home.path(), &["refresh", "--json"]);
    let reading = spawn(home.path(), &["get", "--json"]);

    let refreshed = capture(refreshing.wait_with_output().expect("refresh"));
    let read = capture(reading.wait_with_output().expect("get"));

    assert_eq!(refreshed.code, 0, "stderr: {}", refreshed.stderr);
    assert_eq!(read.code, 0, "stderr: {}", read.stderr);
    assert_eq!(
        server.path_hits(USAGE_PATH),
        1,
        "one refresh, one usage call"
    );

    let read_value = envelope(&read);
    assert_eq!(read_value["accounts"][0]["status"], "ok");
    assert_eq!(
        read_value["accounts"][0]["observed_at"],
        envelope(&refreshed)["accounts"][0]["observed_at"],
        "get reused the refresh that was already running"
    );
}

#[test]
fn crd_11_a_get_that_cannot_take_the_lock_returns_the_old_snapshot_as_unavailable() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );
    let observed_at =
        Timestamp::from_second(Timestamp::now().as_second() - 600).expect("ten minutes ago");
    seed_ok_snapshot(home.path(), observed_at);

    // Another process (this test) holds the account lock for longer than the wait.
    let guard = AccountLock::acquire(
        &home.path().join("state/locks"),
        &AccountId::new("codex-work"),
        Duration::ZERO,
        &SystemClock,
    )
    .expect("acquire the account lock")
    .expect("nothing else holds it");

    let started = Instant::now();
    let output = run(home.path(), &["get", "--json"]);
    let elapsed = started.elapsed();
    drop(guard);

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert!(
        elapsed >= Duration::from_secs(7),
        "get waits out the refresh timeout (waited {elapsed:?})"
    );
    assert_eq!(server.hits(), 0, "no request was made");

    let value = envelope(&output);
    assert_eq!(value["accounts"][0]["status"], "unavailable");
    assert_eq!(
        value["accounts"][0]["observed_at"],
        observed_at.to_string(),
        "the observation time does not move"
    );
    assert_eq!(
        value["accounts"][0]["windows"].as_array().map(Vec::len),
        Some(1),
        "the old numbers are still shown"
    );
    assert_eq!(value["accounts"][0]["windows"][0]["used_percent"], 42.0);

    let stored = read_snapshot(home.path());
    assert_eq!(stored["status"], "ok", "the disk snapshot is not rewritten");
    assert_eq!(stored["observed_at"], observed_at.to_string());
}

#[test]
fn crd_12_a_refresh_that_cannot_take_the_lock_fails_without_writing() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );
    let observed_at =
        Timestamp::from_second(Timestamp::now().as_second() - 600).expect("ten minutes ago");
    seed_ok_snapshot(home.path(), observed_at);
    let before = read_snapshot(home.path());

    let guard = AccountLock::acquire(
        &home.path().join("state/locks"),
        &AccountId::new("codex-work"),
        Duration::ZERO,
        &SystemClock,
    )
    .expect("acquire the account lock")
    .expect("nothing else holds it");

    let started = Instant::now();
    let output = run(home.path(), &["refresh", "--json"]);
    let elapsed = started.elapsed();
    drop(guard);

    assert_ne!(output.code, 0, "refresh must not pretend to have succeeded");
    assert!(
        elapsed >= Duration::from_secs(7),
        "refresh waits out the refresh timeout (waited {elapsed:?})"
    );
    assert_eq!(server.hits(), 0);

    assert_eq!(read_snapshot(home.path()), before, "nothing was rewritten");
    assert_eq!(
        directory_names(&home.path().join("cache/snapshots")),
        ["codex-work.json"],
        "no new snapshot file appeared"
    );
    assert!(temporary_files(home.path()).is_empty());
}

#[test]
fn a_failure_backs_off_across_processes() {
    let home = temp_home();
    let server = Server::with_status(500, "{\"error\":{\"message\":\"internal error\"}}");
    // Zero interval on purpose: only the recorded backoff can stop the second process.
    write_config_with_limits(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
        0,
        300,
    );

    let failed = run(home.path(), &["refresh", "--json"]);
    assert_eq!(failed.code, 1, "a failed account makes refresh exit 1");
    assert_eq!(server.hits(), 1);

    let blocked = run(home.path(), &["get", "--json"]);
    assert_eq!(blocked.code, 0, "stderr: {}", blocked.stderr);
    assert_eq!(
        server.hits(),
        1,
        "state.json carries the backoff into the next process"
    );
    assert_eq!(envelope(&blocked)["accounts"][0]["status"], "unavailable");

    let state: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.path().join("state/state.json")).expect("state file"),
    )
    .expect("parseable state");
    let record = &state["codex-work"];
    assert_eq!(record["backoff_level"], 1);
    let last: Timestamp = record["last_attempt_at"]
        .as_str()
        .expect("last attempt")
        .parse()
        .expect("timestamp");
    let next: Timestamp = record["next_attempt_at"]
        .as_str()
        .expect("next attempt")
        .parse()
        .expect("timestamp");
    assert_eq!(next.as_second() - last.as_second(), 60);
}

#[test]
fn crd_13_a_lock_left_by_a_dead_process_is_reclaimed_without_waiting() {
    let home = temp_home();
    let server = Server::start(fixture_text("ok-full", "usage.json"));
    write_config(
        home.path(),
        &server.base_url(),
        &fixture("ok-full", "auth.json"),
    );

    let mut corpse = Command::new("true")
        .spawn()
        .expect("spawn a process that exits at once");
    let dead_pid = corpse.id();
    corpse.wait().expect("reap the process");

    let locks = home.path().join("state/locks");
    fs::create_dir_all(&locks).expect("locks dir");
    fs::write(
        locks.join("codex-work.lock"),
        format!("{{\"pid\":{dead_pid},\"started_at\":\"2026-11-13T00:00:00Z\"}}"),
    )
    .expect("write the stale lock");

    let started = Instant::now();
    let output = run(home.path(), &["refresh", "--json"]);
    let elapsed = started.elapsed();

    assert_eq!(output.code, 0, "stderr: {}", output.stderr);
    assert_eq!(server.path_hits(USAGE_PATH), 1, "the refresh ran");
    assert!(
        elapsed < Duration::from_secs(5),
        "a dead holder is not waited for (waited {elapsed:?})"
    );
    assert_eq!(envelope(&output)["accounts"][0]["status"], "ok");
}
